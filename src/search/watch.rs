//! 变更监视：文件被新建 / 删除 / 改名时，索引不必整盘重扫。
//!
//! 为什么不读系统变更日志（USN）：读它要**管理员权限的卷句柄**，而 Rove 的
//! 主进程常年是普通权限（提权只用来做一次性的建库）。要读日志就得常驻一个
//! 带权限的帮手进程 —— 那是架构级改动。监视目录不需要任何权限，覆盖的正是
//! 「Rove 开着的时候改了什么」，而这恰恰是用户要求「刚下载的文件马上搜得到」
//! 的那个场景；Rove 关着期间的变化由下次重建覆盖（见 `refresh_if_stale`）。
//!
//! 每个盘一棵递归监视：`ReadDirectoryChangesW` 阻塞在工作线程里，凑齐一批
//! 就交给索引线程应用。缓冲区溢出不逐条补，直接让索引作废重扫 —— 漏一条
//! 变更就会变成「索引里有、实际已经删了」这种最难解释的状态。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 一条变更。
pub struct Change {
    pub path: PathBuf,
    /// true = 这个路径已经不存在了（删除 / 改名走了 / 监视溢出后无法判断）。
    pub removed: bool,
}

fn to_wide(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// 一组正在运行的监视。丢掉它就会让所有线程退出。
pub struct Watchers {
    stop: Arc<AtomicBool>,
    /// 每棵的目录句柄（raw HANDLE）。收工时逐个 `CancelIoEx` + `CloseHandle`，
    /// 阻塞在 `ReadDirectoryChangesW` 里的线程才会醒来退出。
    handles: Arc<Mutex<Vec<usize>>>,
}

impl Drop for Watchers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.handles.lock() {
            for raw in g.drain(..) {
                let h = raw as windows_sys::Win32::Foundation::HANDLE;
                unsafe {
                    windows_sys::Win32::System::IO::CancelIoEx(h, std::ptr::null_mut());
                    windows_sys::Win32::Foundation::CloseHandle(h);
                }
            }
        }
    }
}

/// 在每块盘上开一棵递归监视；`sink` 由索引线程处理变更（可能被并发调用）。
///
/// 取不到句柄的盘直接跳过：监视只是「让结果更新鲜」，拿不到就退回按需重扫，
/// 不该因此影响索引本身。
pub fn start(
    roots: Vec<PathBuf>,
    sink: impl Fn(Vec<Change>) + Send + Sync + 'static,
) -> Option<Watchers> {
    let stop = Arc::new(AtomicBool::new(false));
    let handles: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(sink);
    for root in roots {
        // 句柄在这里就打开：拿得到才算「这块盘在看着」。一个都拿不到时返回
        // `None` —— 否则外面会以为监视正常工作，于是「索引过期」那条永远不生效。
        let Some(handle) = open_dir(&root) else {
            crate::logln!("watch: cannot watch {root:?}, skipped");
            continue;
        };
        if let Ok(mut g) = handles.lock() {
            g.push(handle as usize);
        }
        let stop = stop.clone();
        let sink = sink.clone();
        let name = format!("rove-watch-{}", root.display());
        let root_for_thread = root.clone();
        let handle_bits = handle as usize;
        let spawned = std::thread::Builder::new().name(name).spawn(move || {
            let handle = handle_bits as windows_sys::Win32::Foundation::HANDLE;
            watch_root(handle, &root_for_thread, &stop, &*sink);
        });
        if let Err(e) = spawned {
            crate::logln!("!! watch: cannot start a thread for {root:?}: {e}");
        }
    }
    if handles.lock().map(|g| g.is_empty()).unwrap_or(true) {
        return None;
    }
    Some(Watchers { stop, handles })
}

/// 打开一个目录句柄用于监视（需要 `FILE_FLAG_BACKUP_SEMANTICS` 才能开目录）。
#[cfg(windows)]
fn open_dir(root: &std::path::Path) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide = to_wide(root);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    (handle != INVALID_HANDLE_VALUE).then_some(handle)
}

#[cfg(not(windows))]
fn open_dir(_root: &std::path::Path) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    None
}

#[cfg(windows)]
fn watch_root(
    handle: windows_sys::Win32::Foundation::HANDLE,
    root: &std::path::Path,
    stop: &AtomicBool,
    sink: &(impl Fn(Vec<Change>) + ?Sized),
) {
    use windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED;
    use windows_sys::Win32::Storage::FileSystem::{
        ReadDirectoryChangesW, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    };
    // 64 KiB 一次能装几百条变更；系统在两次读取之间做的事比这多得多时会
    // 直接报「溢出」，我们就让它整盘重扫，而不是悄悄漏掉几条。
    let mut buf = vec![0u8; 64 * 1024];
    // 只要「名字出现/消失」。大小和时间戳的变化不影响能不能搜到它，却会
    // 因为任何文件被写入而刷出成吨的通知 —— 我们自己的日志文件就在被监视的盘上，
    // 每写一行日志都回一份通知，缓冲区很快溢出，索引跟着反复重建（真机踩过）。
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut got: u32 = 0;
        let ok = unsafe {
            ReadDirectoryChangesW(
                handle,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                1, // 递归
                filter,
                &mut got,
                std::ptr::null_mut(),
                None,
            )
        };
        if ok == 0 {
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if err == ERROR_OPERATION_ABORTED {
                break; // 收工
            }
            if err == windows_sys::Win32::Foundation::ERROR_NOTIFY_ENUM_DIR {
                // 变更太多，系统已经丢过事件：这份索引不再可信。
                crate::logln!("watch: change buffer overflowed, index will be rebuilt");
                crate::search::index::on_watch_overflow();
                break;
            }
            // 盘暂时不可访问（休眠 / 拔了）：等一下再来。
            std::thread::sleep(std::time::Duration::from_millis(1000));
            continue;
        }
        if got == 0 {
            continue;
        }
        let changes = parse_records(root, &buf[..got as usize]);
        if !changes.is_empty() {
            sink(changes);
        }
    }
    crate::logln!("watch: stopped for {root:?}");
}

/// 把 `FILE_NOTIFY_INFORMATION` 链解析成路径变更。
#[cfg(windows)]
fn parse_records(root: &std::path::Path, buf: &[u8]) -> Vec<Change> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ACTION_ADDED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME,
        FILE_ACTION_RENAMED_OLD_NAME,
    };

    const HEADER: usize = 12; // NextEntryOffset(4) + Action(4) + FileNameLength(4)
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + HEADER <= buf.len() {
        let next = u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]) as usize;
        let action = u32::from_le_bytes([buf[at + 4], buf[at + 5], buf[at + 6], buf[at + 7]]);
        let len = u32::from_le_bytes([buf[at + 8], buf[at + 9], buf[at + 10], buf[at + 11]])
            as usize;
        let name_at = at + HEADER;
        if len == 0 || name_at + len > buf.len() {
            break;
        }
        let name = String::from_utf16_lossy(
            &buf[name_at..name_at + len]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<u16>>(),
        );
        let path = root.join(name.trim_end_matches('\\'));
        match action {
            FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => {
                out.push(Change { path, removed: true })
            }
            FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
                out.push(Change { path, removed: false })
            }
            // 其余（含 FILE_ACTION_MODIFIED）一律忽略：内容变了不影响搜索。
            _ => {}
        }
        if next == 0 {
            break;
        }
        at += next;
    }
    out
}

#[cfg(not(windows))]
fn watch_root(
    _handle: windows_sys::Win32::Foundation::HANDLE,
    _root: &std::path::Path,
    _stop: &AtomicBool,
    _sink: &(impl Fn(Vec<Change>) + ?Sized),
) {
}

#[cfg(not(windows))]
fn parse_records(_root: &std::path::Path, _buf: &[u8]) -> Vec<Change> {
    Vec::new()
}
