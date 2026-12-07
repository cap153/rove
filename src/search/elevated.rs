//! 只把「读磁盘目录总表（MFT）」这一步提权，主程序保持普通权限。
//!
//! 为什么不把整个程序设成「以管理员身份运行」：那会让资源管理器无法把文件
//! 拖进 Rove（跨完整性级别的拖放被系统拦掉），一部分普通权限下的右键菜单
//! 扩展也会消失。而读 MFT 只需要一个短暂的、只做一件事的子进程。
//!
//! 做法：用 `runas` 动词再启动一份自己，参数 `--mft-index-build <输出路径>`。
//! 子进程扫完把索引写成指定文件就退出，父进程校验通过后原子替换正式缓存。
//! 用户在 UAC 对话框点「否」= 子进程根本没起来，父进程退回普通方式扫描。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// 输出文件：与正式缓存同目录（改名要在同一个卷上）。
pub fn staging_path() -> PathBuf {
    let mut path = crate::search::index::cache_path();
    path.set_file_name("index.elevated.bin");
    path
}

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

/// 拉起提权子进程建索引，成功返回它写出的文件路径。
///
/// 返回 `None` 的三种情况都说清楚：用户点了「否」、子进程没起来、子进程
/// 中途失败或被取消 —— 调用方一律退回普通权限的原位扫描。
#[cfg(windows)]
pub fn build_elevated(stop: &AtomicBool) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let out = staging_path();
    let _ = std::fs::remove_file(&out);
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            crate::logln!("index: elevated build skipped, cannot locate own exe: {e}");
            mark_declined();
            return None;
        }
    };

    // 把配置路径一起交过去：`runas` 拉起的进程不保证继承环境变量，让它按
    // `APPDATA` 自己推的话，可能读到别的账户的配置 —— 排除的盘和目录名就失效了。
    let cfg = crate::config::Config::config_path()
        .map(|p| format!(" --config \"{}\"", p.display()))
        .unwrap_or_default();
    let mut params: Vec<u16> = format!("--mft-index-build \"{}\"{}", out.display(), cfg)
        .encode_utf16()
        .chain([0])
        .collect();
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
    // 子进程没有窗口，SW_HIDE 只是别让它抢焦点。
    info.nShow = windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    crate::logln!("index: asking for elevations to build the index with MFT");
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            crate::logln!("index: elevation declined by user, falling back to normal scan");
        } else {
            crate::logln!("index: elevation failed ({code}), falling back to normal scan");
        }
        mark_declined();
        return None;
    }
    let handle = info.hProcess;
    if handle.is_null() {
        mark_declined();
        return None;
    }

    let mut cancelled = false;
    let mut exit_code: u32 = 1;
    loop {
        let wait = unsafe { WaitForSingleObject(handle, 250) };
        if wait == WAIT_OBJECT_0 {
            unsafe { GetExitCodeProcess(handle, &mut exit_code) };
            break;
        }
        if wait != WAIT_TIMEOUT {
            break;
        }
        if stop.load(Ordering::Relaxed) {
            // 取消：直接结束子进程。它只写一个临时文件，半成品会在下次建库时
            // 被清掉，正式缓存一个字节都没被动过。
            unsafe { TerminateProcess(handle, 1) };
            let _ = unsafe { WaitForSingleObject(handle, 2000) };
            cancelled = true;
            break;
        }
    }
    unsafe { CloseHandle(handle) };

    if cancelled {
        let _ = std::fs::remove_file(&out);
        crate::logln!("index: elevated build cancelled");
        return None;
    }
    if exit_code != 0 {
        crate::logln!("index: elevated build exited with code {exit_code}");
        let _ = std::fs::remove_file(&out);
        return None;
    }
    if std::fs::metadata(&out).map(|m| m.len() > 64).unwrap_or(false) {
        Some(out)
    } else {
        crate::logln!("index: elevated build produced no output file");
        let _ = std::fs::remove_file(&out);
        None
    }
}

#[cfg(not(windows))]
pub fn build_elevated(_stop: &AtomicBool) -> Option<PathBuf> {
    None
}
