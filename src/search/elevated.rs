//! 需要管理员权限的那几步（读磁盘目录总表、读文件系统变更日志）交给索引服务，
//! 主程序始终保持普通权限。
//!
//! 为什么不把整个程序设成「以管理员身份运行」：那会让资源管理器无法把文件
//! 拖进 Rove（跨完整性级别的拖放被系统拦掉），一部分普通权限下的右键菜单
//! 扩展也会消失。
//!
//! 这里的职责只剩两件：
//! - 需要权限时确认服务可用；没装就弹**一次** `runas` 把它装上（`--service-install`）。
//!   装好之后所有建库、追赶都由服务代劳，不再询问。
//! - 没有服务、或者用户拒绝了权限时如实返回「不可用」，调用方退回普通权限的
//!   逐层扫描 —— 结果一样，只是慢。
//!
//! 服务本身另见 [`super::service`]。

use std::sync::atomic::{AtomicBool, Ordering};

/// 本轮运行期间用户是否拒绝过（或提权一直失败）。
///
/// 拒绝之后**不再弹窗**：每重建一次索引就弹一次 UAC 是不能接受的打扰，
/// 而且被拒说明用户就是不想提权。
static DECLINED: AtomicBool = AtomicBool::new(false);

/// 连续失败次数：提权起来了但子进程失败、或者产出装不进去。
///
/// 这类失败**不提示用户**（弹窗本身已经发生过），但如果每次都弹一次 UAC 却
/// 什么都得不到，重建索引就变成每回都闪一下授权框的骚扰。两次不成功就当作
/// 「这台机器上这条路走不通」，本次运行不再尝试。
static FAILS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 本进程是否已经是管理员。
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::BOOL;
    use windows_sys::Win32::Security::{CheckTokenMembership, SID_IDENTIFIER_AUTHORITY};

    // 管理员组的 SID 是固定的「S-1-5-32-544」，用 AllocateAndInitializeSid 拼出来
    // 比查名字可靠（本地化系统上组名不是 "Administrators"）。
    // 前两个子权威都是 0（SECURITY_NULL_SID_AUTHORITY），所以整段填 0。
    let mut authority = SID_IDENTIFIER_AUTHORITY { Value: [0u8; 6] };
    let mut sid: *mut core::ffi::c_void = std::ptr::null_mut();
    let ok = unsafe {
        windows_sys::Win32::Security::AllocateAndInitializeSid(
            &mut authority,
            2,
            32,
            544,
            0,
            0,
            0,
            0,
            0,
            0,
            &mut sid,
        )
    };
    if ok == 0 {
        return false;
    }
    let mut member: BOOL = 0;
    let rc = unsafe { CheckTokenMembership(std::ptr::null_mut(), sid, &mut member) };
    unsafe { windows_sys::Win32::Security::FreeSid(sid) };
    rc != 0 && member != 0
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// 用户重新打开了这个开关：本次运行里允许再问一次。
pub fn allow_again() {
    DECLINED.store(false, Ordering::Relaxed);
    FAILS.store(0, Ordering::Relaxed);
}

/// 这一次提权没换成能用的索引（子进程失败 / 产出装不进去）。
///
/// 连续两次就放弃：下一轮重建不再弹 UAC，直接原位扫描。
pub fn note_failure() {
    let n = FAILS.fetch_add(1, Ordering::Relaxed) + 1;
    if n >= 2 {
        DECLINED.store(true, Ordering::Relaxed);
    }
}

/// 现在该不该尝试提权建库。
pub fn should_try() -> bool {
    !DECLINED.load(Ordering::Relaxed) && !is_elevated()
}

/// 用户拒绝过 / 提权不可用：本次运行不再尝试。
pub fn mark_declined() {
    DECLINED.store(true, Ordering::Relaxed);
}

fn cache_dir() -> Option<std::path::PathBuf> {
    crate::search::index::cache_path().parent().map(|d| d.to_path_buf())
}

/// 用 `runas` 拉起一份提权的一次性任务，等它退出。
///
/// 只有「装 / 卸索引服务」这种用户明确点的动作会走这里 —— 它们本来就需要一次
/// UAC，而且一装一卸只发生一次。
#[cfg(windows)]
pub fn run_elevated_wait(params: &str, limit: std::time::Duration) -> Option<u32> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let exe = std::env::current_exe().ok()?;
    let mut params: Vec<u16> = params.encode_utf16().chain([0]).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
    let file: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_mut_ptr();
    info.nShow = windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    crate::logln!("elevated: asking to run {params_echo}", params_echo = String::from_utf16_lossy(
        &params[..params.len().saturating_sub(1)]
    ));
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            crate::logln!("elevated: declined by user");
        } else {
            crate::logln!("elevated: failed to start ({code})");
        }
        return None;
    }
    let handle = info.hProcess;
    if handle.is_null() {
        return None;
    }
    let deadline = std::time::Instant::now() + limit;
    let mut exit_code: u32 = 1;
    loop {
        let wait = unsafe { WaitForSingleObject(handle, 250) };
        if wait == WAIT_OBJECT_0 {
            unsafe { GetExitCodeProcess(handle, &mut exit_code) };
            break;
        }
        if wait != WAIT_TIMEOUT || std::time::Instant::now() > deadline {
            unsafe { force_terminate(handle) };
            break;
        }
    }
    unsafe { CloseHandle(handle) };
    Some(exit_code)
}

#[cfg(windows)]
unsafe fn force_terminate(handle: windows_sys::Win32::Foundation::HANDLE) {
    unsafe { windows_sys::Win32::System::Threading::TerminateProcess(handle, 1) };
}

#[cfg(not(windows))]
pub fn run_elevated_wait(_params: &str, _limit: std::time::Duration) -> Option<u32> {
    None
}

/// 「正在装服务」标记：设置页拨开关和索引线程可能同时想装，只允许一个真去。
static INSTALLING: AtomicBool = AtomicBool::new(false);

/// 「服务正在建库」标记：服务是一条一条处理的，排两个请求等于把同一块盘扫两遍。
static SERVICE_BUSY: AtomicBool = AtomicBool::new(false);

/// 排队等前一轮服务建完（顺手把已经写好的盘装上去）。
///
/// 索引服务一次只做一件事，请求发出去就停不下来。因此「上一轮还在跑时又点了一次
/// 重扫」不该再往后排一个请求 —— 那会把同一块盘连扫两遍（真机上 C 盘一轮 4~5 秒）。
/// 直接等前一轮、收它的暂存文件就够了。
fn wait_for_running_job(stop: &AtomicBool, on_tick: &mut dyn FnMut()) -> bool {
    crate::logln!("index: a service build is already running, waiting for it");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while SERVICE_BUSY.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        on_tick();
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let _ = stop;
    true
}

/// 占住「服务建库」这个坑，离开作用域时自动放开。
struct JobSlot;
impl Drop for JobSlot {
    fn drop(&mut self) {
        SERVICE_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 装索引服务（同一时刻只真正执行一次，其余的等它出结果）。
///
/// 触发点有两个：用户拨设置里那个开关、索引线程发现服务不在。两处同时发起
/// 就会弹两个 UAC —— 真机上一次拨开关就弹了两次框，就是这么来的。
pub fn install_service() -> bool {
    if super::service::is_installed() {
        return true;
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(150);
        while INSTALLING.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        return super::service::is_installed();
    }
    // 无论成败都要清标记，否则后来的调用会一直等。
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            INSTALLING.store(false, Ordering::SeqCst);
        }
    }
    let _clear = Clear;
    match run_elevated_wait("--service-install", std::time::Duration::from_secs(180)) {
        Some(0) => super::service::is_installed(),
        _ => false,
    }
}

/// 建索引（走索引服务）。
///
/// 服务已经在跑就直接派活；没装的时候只有**用户明确点出来的那一次**才申请
/// 权限去装它 —— 装完就不再弹，之后的每一次重建都直接走服务。
///
/// `on_tick` 在等待期间每 250ms 调一次，调用方趁这个空隙把服务已经写好的盘装
/// 上去（D 盘还在扫的时候 C 盘就能搜到了）。
#[cfg(windows)]
pub fn build_elevated(
    stop: &AtomicBool,
    full: bool,
    prompt_ok: bool,
    mut on_tick: impl FnMut(),
) -> Option<bool> {
    if !ensure_service(prompt_ok, "index") {
        crate::logln!("index: no index service, building inside the app");
        return None;
    }
    let job = || {
        super::service::build_request(
            crate::config::Config::config_path().as_deref(),
            cache_dir().as_deref(),
            full,
        )
    };
    if SERVICE_BUSY.swap(true, Ordering::SeqCst) {
        let mut tick = || on_tick();
        return wait_for_running_job(stop, &mut tick).then_some(true);
    }
    let _slot = JobSlot;
    let mut tick = || on_tick();
    if let Some(done) = super::service::run_job(job(), stop, &mut tick) {
        let _ = done;
        return Some(true);
    }
    // 服务在、但起不来（记录正处在「已标记删除」、或 exe 被换掉）：重装一次再试。
    // 只有用户明确点出来的那一轮允许这么做，后台自己触发的不弹框。
    if prompt_ok && install_service() {
        crate::logln!("index: index service reinstalled, retrying");
        return super::service::run_job(job(), stop, &mut tick).map(|_| true);
    }
    None
}

#[cfg(not(windows))]
pub fn build_elevated(
    _stop: &AtomicBool,
    _full: bool,
    _prompt_ok: bool,
    _on_tick: impl FnMut(),
) -> Option<bool> {
    None
}

/// 用变更日志追赶「关着期间」的变化（走索引服务）。
///
/// 服务只读日志、只写每盘一个结果文件，正式索引一个字节都不动 —— 装不进去就
/// 当没发生过，退回整盘重扫。
///
/// 后台自己触发的那一轮（`prompt_ok = false`）在没有服务时直接跳过：用户没在等，
/// 弹框就是打断。
#[cfg(windows)]
pub fn catch_up(stop: &AtomicBool, prompt_ok: bool) -> Option<bool> {
    if !ensure_service(prompt_ok, "usn") {
        crate::logln!("usn: no index service, skipping the change journal");
        return None;
    }
    let job = || {
        super::service::catchup_request(
            crate::config::Config::config_path().as_deref(),
            cache_dir().as_deref(),
        )
    };
    if SERVICE_BUSY.swap(true, Ordering::SeqCst) {
        let mut tick = || {};
        return wait_for_running_job(stop, &mut tick).then_some(true);
    }
    let _slot = JobSlot;
    let mut tick = || {};
    if let Some(_done) = super::service::run_job(job(), stop, &mut tick) {
        return Some(true);
    }
    if prompt_ok && install_service() {
        crate::logln!("usn: index service reinstalled, retrying");
        return super::service::run_job(job(), stop, &mut tick).map(|_| true);
    }
    None
}

/// 确认索引服务可用；没装时，如果这一轮允许弹框，就弹**一次** UAC 把它装上。
///
/// 装服务只发生一次：装好之后所有建索引 / 读日志都由它代劳，不再申请权限。
/// 被拒之后本次运行不再询问（`should_try`），用户可以在设置里把开关重拨一次。
#[cfg(windows)]
fn ensure_service(prompt_ok: bool, tag: &str) -> bool {
    if super::service::is_installed() {
        return true;
    }
    if !prompt_ok {
        crate::logln!("{tag}: index service not installed, not asking for permissions");
        return false;
    }
    if !should_try() {
        return false;
    }
    crate::logln!("{tag}: installing the index service (this is the only permission prompt)");
    if install_service() {
        crate::logln!("{tag}: index service installed");
        allow_again();
        true
    } else {
        crate::logln!("{tag}: index service was not installed, falling back");
        mark_declined();
        false
    }
}

#[cfg(not(windows))]
pub fn catch_up(_stop: &AtomicBool, _prompt_ok: bool) -> Option<bool> {
    None
}
