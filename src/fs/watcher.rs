//! 当前目录树文件变更监听器（基于 Windows ReadDirectoryChangesW）。
//!
//! 监听给定目录及其整棵子树：任何深层文件的增删改都会通过 `tx` 回传其完整路径，
//! 由上层（app.rs）逆向反查出当前视图中的直接子目录并触发容量重算。

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

#[cfg(windows)]
pub struct DirWatcher {
    handle: windows_sys::Win32::Foundation::HANDLE,
    pub path: PathBuf,
    /// 监听线程是否还活着。`ReadDirectoryChangesW` 出错、目录被删、盘被弹出、
    /// `tx` 另一端关掉——线程都会悄悄退出，而这个结构体还留在调用方手里。
    /// 没有这个标志的话调用方会一直以为「已经在监听了」，直到用户切换目录才恢复。
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(windows))]
pub struct DirWatcher {
    pub path: PathBuf,
}

impl DirWatcher {
    #[cfg(windows)]
    pub fn start(dir: &Path, tx: Sender<PathBuf>) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        let mut wide_path: Vec<u16> = dir.as_os_str().encode_wide().collect();
        wide_path.push(0);

        let handle = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            return None;
        }

        let root = dir.to_path_buf();
        // HANDLE 是裸指针（*mut c_void），不实现 Send；中转成 usize 以满足跨线程要求。
        let thread_handle = handle as usize;
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let thread_alive = std::sync::Arc::clone(&alive);
        std::thread::Builder::new()
            .name("rove-dir-watcher".into())
            .spawn(move || {
                // 退出时（任何一条出路：句柄被关、目录没了、频道断了）置 false，
                // 上层下次用到时会重建监听器。
                struct MarkDead(std::sync::Arc<std::sync::atomic::AtomicBool>);
                impl Drop for MarkDead {
                    fn drop(&mut self) {
                        self.0
                            .store(false, std::sync::atomic::Ordering::Release);
                    }
                }
                let _dead = MarkDead(thread_alive);
                let h = thread_handle as windows_sys::Win32::Foundation::HANDLE;
                // 32KB 对齐缓冲区，可承载大量并发文件变动
                let mut buffer = [0u8; 32768];

                loop {
                    let mut bytes_returned = 0u32;
                    let success = unsafe {
                        ReadDirectoryChangesW(
                            h,
                            buffer.as_mut_ptr() as _,
                            buffer.len() as u32,
                            1, // bWatchSubtree = TRUE：递归监听整棵子树
                            FILE_NOTIFY_CHANGE_FILE_NAME
                                | FILE_NOTIFY_CHANGE_DIR_NAME
                                | FILE_NOTIFY_CHANGE_SIZE
                                | FILE_NOTIFY_CHANGE_LAST_WRITE,
                            &mut bytes_returned,
                            std::ptr::null_mut(),
                            None,
                        )
                    };

                    // 句柄被外部 CloseHandle 时 success 为 0，正常退出线程
                    if success == 0 || bytes_returned == 0 {
                        break;
                    }

                    // 解析变长的 FILE_NOTIFY_INFORMATION 结构体链表
                    let mut offset = 0usize;
                    loop {
                        let info = unsafe {
                            &*buffer
                                .as_ptr()
                                .add(offset)
                                .cast::<FILE_NOTIFY_INFORMATION>()
                        };
                        let name_len = (info.FileNameLength / 2) as usize;
                        let slice =
                            unsafe { std::slice::from_raw_parts(info.FileName.as_ptr(), name_len) };
                        let rel_name = String::from_utf16_lossy(slice);
                        let changed_path = root.join(rel_name);

                        if tx.send(changed_path).is_err() {
                            return;
                        }

                        if info.NextEntryOffset == 0 {
                            break;
                        }
                        offset += info.NextEntryOffset as usize;
                        if offset >= buffer.len() {
                            break;
                        }
                    }
                }
            })
            .ok();

        Some(Self {
            handle,
            path: dir.to_path_buf(),
            alive,
        })
    }

    /// 监听线程还在跑吗？false 表示这个监听器已经死了，应当丢掉重建。
    #[cfg(windows)]
    pub fn is_alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Acquire)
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
        let handle = self.handle as usize;
        // 核心修复：严禁在 UI 线程同步调用 CloseHandle！
        // 阻塞中的 ReadDirectoryChangesW 在被 CloseHandle 取消时，内核需撤消挂起的 IRP，
        // 会阻塞调用线程 2~5 秒。移至后台线程异步销毁，UI 线程 0ms 瞬间返回。
        std::thread::spawn(move || unsafe {
            windows_sys::Win32::Foundation::CloseHandle(handle as _);
        });
    }
}

#[cfg(all(test, windows))]
mod signal_tests {
    use super::{DirSignal, SignalState};
    use std::time::{Duration, Instant};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rove-signal-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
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
