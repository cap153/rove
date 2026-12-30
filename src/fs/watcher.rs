//! 当前目录树文件变更监听器（基于 Windows ReadDirectoryChangesW）。
//!
//! 监听给定目录及其整棵子树：任何深层文件的增删改都会通过 `tx` 回传其完整路径，
//! 由上层（app.rs）逆向反查出当前视图中的直接子目录并触发容量重算。

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

#[cfg(windows)]
pub struct DirWatcher {
    pub path: PathBuf,
    stop: std::sync::Arc<OwnedHandle>,
    worker: std::thread::JoinHandle<()>,
}

#[cfg(not(windows))]
pub struct DirWatcher {
    pub path: PathBuf,
}

impl DirWatcher {
    /// 只建停止信号、派工。打开目录（包括跟随联接）可能很慢，失败由 is_alive 反映。
    #[cfg(windows)]
    pub fn start(dir: &Path, tx: Sender<PathBuf>) -> Option<Self> {
        let root = dir.to_path_buf();
        let stop = std::sync::Arc::new(new_event()?);
        let worker_stop = stop.clone();
        let worker = std::thread::Builder::new()
            .name("rove-dir-watcher".into())
            .spawn(move || watch_directory(&root, &worker_stop, &tx))
            .ok()?;

        Some(Self {
            path: dir.to_path_buf(),
            stop,
            worker,
        })
    }

    /// 监听线程还在跑吗？false 表示这个监听器已经死了，应当丢掉重建。
    #[cfg(windows)]
    pub fn is_alive(&self) -> bool {
        !self.worker.is_finished()
    }

    #[cfg(not(windows))]
    pub fn is_alive(&self) -> bool {
        false
    }

    #[cfg(not(windows))]
    pub fn start(_dir: &Path, _tx: Sender<PathBuf>) -> Option<Self> {
        None
    }
}

#[cfg(windows)]
fn new_event() -> Option<OwnedHandle> {
    use windows_sys::Win32::System::Threading::CreateEventW;
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    (!event.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(event) })
}

#[cfg(windows)]
fn watch_directory(root: &Path, stop: &OwnedHandle, tx: &Sender<PathBuf>) {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt};
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_IO_PENDING, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE,
    };
    use windows_sys::Win32::System::Threading::{
        ResetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    let stopped = || unsafe { WaitForSingleObject(stop.as_raw_handle(), 0) != WAIT_TIMEOUT };
    if stopped() {
        return;
    }
    let Ok(dir) = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
        .open(root)
    else {
        return;
    };
    let Some(done) = new_event() else { return };
    let events = [stop.as_raw_handle(), done.as_raw_handle()];
    let handle = dir.as_raw_handle();
    // ReadDirectoryChangesW 要求缓冲区 DWORD 对齐，长度则以字节为单位。
    let mut buffer = [0u32; 8192];
    let capacity = std::mem::size_of_val(&buffer) as u32;
    while !stopped() && unsafe { ResetEvent(done.as_raw_handle()) } != 0 {
        let mut io: OVERLAPPED = unsafe { std::mem::zeroed() };
        io.hEvent = done.as_raw_handle();
        let io_ptr = &raw mut io;
        let mut bytes = 0;
        unsafe {
            let ok = ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr().cast(),
                capacity,
                1, // bWatchSubtree = TRUE：递归监听整棵子树
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                std::ptr::null_mut(),
                io_ptr,
                None,
            );
            if ok == 0 && GetLastError() != ERROR_IO_PENDING {
                return;
            }
            // 停止事件手动复位且排在首位：即使在打开目录或重挂读取期间收到停止，
            // 也不会错过。取消后仍要等内核交还 io 和 buffer，才能退出这个作用域。
            if WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) != WAIT_OBJECT_0 + 1 {
                CancelIoEx(handle, io_ptr);
                GetOverlappedResult(handle, io_ptr, &mut bytes, 1);
                return;
            }
            if GetOverlappedResult(handle, io_ptr, &mut bytes, 1) == 0
                || !(1..=capacity).contains(&bytes)
            {
                return;
            }
        }

        // FILE_NOTIFY_INFORMATION：三个 DWORD 后跟变长 UTF-16 文件名（无结尾 NUL）。
        let mut remaining = bytes as usize;
        let mut record = &buffer[..];
        while remaining >= 12 {
            let next = record[0] as usize;
            let len = record[2] as usize;
            if len == 0 || len % 2 != 0 || len > remaining - 12 {
                break;
            }
            let name = unsafe { std::slice::from_raw_parts(record[3..].as_ptr().cast(), len / 2) };
            let changed_path = root.join(std::ffi::OsString::from_wide(name));
            if tx.send(changed_path).is_err() {
                return;
            }
            if next < 12 + len || next % 4 != 0 || next > remaining {
                break;
            }
            record = &record[next / 4..];
            remaining -= next;
        }
    }
}

/// 「这个目录有没有变化」的内核信号（`FindFirstChangeNotificationW`）。
///
/// 和上面的 [`DirWatcher`] 的区别：它**只告诉你有事发生，不说是谁**，也不用
/// 起线程、不用解析缓冲区。UI 线程每帧 `WaitForSingleObject(handle, 0)` 顺带
/// 查一下，变了再重列 —— 比「每秒对所有打开目录 stat 一遍 mtime」便宜得多，
/// 而且延迟从「最多 1 秒」降到「下一次检查」。
///
/// 只监听**直接子项**（`bWatchSubtree = FALSE`）：列表刷新只关心当前目录里
/// 多了/少了谁，子孙目录里的写入跟我们无关（递归监听会在浏览器写 AppData 时
/// 疯狂唤醒）。
#[cfg(windows)]
pub struct DirSignal {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// 内核变更通知句柄与线程无关：建在后台线程、在 UI 线程 `WaitForSingleObject` /
// `FindNextChangeNotification` / `FindCloseChangeNotification` 都是允许的。
#[cfg(windows)]
unsafe impl Send for DirSignal {}

/// 一次信号查询的结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignalState {
    /// 没有变化。
    Quiet,
    /// 有变化（已重新武装，下次继续查）。
    Changed,
    /// 句柄失效：目录被删掉 / 盘被拔出 / 重新武装失败。调用方按「路径没了」处理。
    Lost,
}

#[cfg(windows)]
impl DirSignal {
    pub fn new(dir: &Path) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FindFirstChangeNotificationW, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
        };

        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let handle = unsafe {
            FindFirstChangeNotificationW(
                wide.as_ptr(),
                0, // bWatchSubtree = FALSE：只看直接子项
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        Some(Self { handle })
    }

    /// 非阻塞查一次（`WaitForSingleObject(handle, 0)`）。
    pub fn poll(&self) -> SignalState {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::Storage::FileSystem::FindNextChangeNotification;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        match unsafe { WaitForSingleObject(self.handle, 0) } {
            WAIT_TIMEOUT => SignalState::Quiet,
            WAIT_OBJECT_0 => {
                // 重新武装；目录已经不存在时这一步会失败。
                if unsafe { FindNextChangeNotification(self.handle) } == 0 {
                    SignalState::Lost
                } else {
                    SignalState::Changed
                }
            }
            // 其它返回值（WAIT_FAILED / WAIT_ABANDONED）都当句柄坏了。
            _ => SignalState::Lost,
        }
    }
}

#[cfg(windows)]
impl Drop for DirSignal {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Storage::FileSystem::FindCloseChangeNotification(self.handle);
        }
    }
}

#[cfg(not(windows))]
pub struct DirSignal;

#[cfg(not(windows))]
impl DirSignal {
    pub fn new(_dir: &Path) -> Option<Self> {
        None
    }
    pub fn poll(&self) -> SignalState {
        SignalState::Quiet
    }
}

#[cfg(windows)]
impl Drop for DirWatcher {
    fn drop(&mut self) {
        // UI 只发停止信号，不 join、不关目录；线程独占目录句柄，退出时自行释放。
        unsafe { windows_sys::Win32::System::Threading::SetEvent(self.stop.as_raw_handle()) };
    }
}

#[cfg(all(test, windows))]
mod signal_tests {
    use super::{DirSignal, DirWatcher, SignalState};
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rove-signal-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    // 发送端只在工作线程里；断开说明监听确实退出，不是仅仅丢掉了 JoinHandle。
    fn wait_disconnected(rx: &Receiver<std::path::PathBuf>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => panic!("目录监听线程没有退出"),
            }
        }
    }

    #[test]
    fn watcher_can_stop_during_startup_and_reports_open_failure() {
        let dir = temp_dir("watch-start");
        let (tx, rx) = channel();
        drop(DirWatcher::start(&dir, tx).unwrap());
        wait_disconnected(&rx);

        let (tx, rx) = channel();
        let watcher = DirWatcher::start(&dir.join("absent"), tx).expect("打开目录应在后台进行");
        wait_disconnected(&rx);
        let deadline = Instant::now() + Duration::from_secs(2);
        while watcher.is_alive() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(!watcher.is_alive(), "打开失败后调用方应能重建监听器");
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn watcher_reports_descendants_then_stops_without_another_change() {
        let dir = temp_dir("watch-stop");
        let sub = dir.join("子目录");
        std::fs::create_dir(&sub).unwrap();
        let (tx, rx) = channel();
        let watcher = DirWatcher::start(&dir, tx).unwrap();
        // 布防是异步的，无通知时重写。Windows 可能先报父目录变化，仍须等到文件本身。
        let file = sub.join("变化.txt");
        let deadline = Instant::now() + Duration::from_secs(5);
        let write_file = || std::fs::write(&file, b"x").unwrap();
        write_file();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待文件变化超时：{file:?}");
            match rx.recv_timeout(remaining.min(Duration::from_millis(30))) {
                Ok(path) if path == file => break,
                Ok(path) => assert_eq!(path, sub, "收到意外的变化路径"),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => write_file(),
                Err(err) => panic!("没有收到文件变化 {file:?}：{err:?}"),
            }
        }
        assert!(watcher.is_alive());
        drop(watcher);
        wait_disconnected(&rx);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 等「有变化」；内核通知不是即时的，最多等 2 秒。
    fn wait_changed(signal: &DirSignal) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if signal.poll() == SignalState::Changed {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    /// 把已经攒下的通知读干净，回到安静状态。
    fn drain(signal: &DirSignal) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if signal.poll() == SignalState::Quiet {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn dir_signal_reports_new_files_and_rearms() {
        let dir = temp_dir("basic");
        let signal = DirSignal::new(&dir).expect("建目录信号");
        assert_eq!(signal.poll(), SignalState::Quiet, "刚建好不该有变化");

        std::fs::write(dir.join("a.txt"), b"x").expect("写文件");
        assert!(wait_changed(&signal), "新建文件要能触发信号");

        // 重新武装之后还能继续报（这是「每次查都要 FindNextChangeNotification」的关键）
        drain(&signal);
        std::fs::write(dir.join("b.txt"), b"y").expect("写第二个文件");
        assert!(wait_changed(&signal), "重新武装后要能再次触发");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_signal_reports_lost_when_directory_disappears() {
        let dir = temp_dir("gone");
        let signal = DirSignal::new(&dir).expect("建目录信号");
        drain(&signal);
        std::fs::remove_dir_all(&dir).expect("删目录");
        // 目录没了：要么报 Changed（父目录里少了一项），要么直接报 Lost。
        // 两种都得让上层能把 pane 回退，所以只要求「不再是 Quiet」。
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut noticed = false;
        while Instant::now() < deadline {
            if signal.poll() != SignalState::Quiet {
                noticed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(noticed, "目录被删掉之后信号必须报点什么");
    }
}
