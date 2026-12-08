//! 索引服务：勾上「建索引时读 NTFS 目录总表」时装成一个按需启动的 Windows 服务。
//!
//! 为什么要有它：读 MFT 和读变更日志都要管理员权限。一次性提权的子进程每做一件
//! 事就得弹一次 UAC —— 用户点两下「重新扫描驱动器」就弹两次。装成服务之后只有
//! **安装那一次**弹框，之后 Rove（普通权限）通过命名管道让它代劳；启动一个服务
//! 本身不需要提权。
//!
//! 安全边界（照 Arke 的做法）：
//! - exe 复制到 `%ProgramFiles%\Rove`，服务指向那份拷贝。以 SYSTEM 身份运行的
//!   进程绝不能放在用户能写的路径上，否则谁都能把 exe 换掉，换成 SYSTEM 权限的
//!   任意代码。
//! - 服务只按需启动，空闲十分钟自己退出，不常驻也不开机自启。
//! - 服务对象只给安装它的那个用户「启动 / 查询状态 / 读权限」，其它人连启动都
//!   不行（默认的 IU 组只给查询，不给启动）。
//! - 管道同样只允许该用户、SYSTEM 和管理员连接。
//! - 卸载时删掉注册和那份拷贝。
//!
//! 服务本身什么也不解析：它只把请求里的参数原样交给自己的一份子进程
//! （`--mft-index-build` / `--usn-catchup`），那两条路径早就存在、也早就被验证过。

#![allow(unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE,
    HANDLE, INVALID_HANDLE_VALUE,
};

/// SCM 里的服务名（`sc start RoveIndex`）。
pub const SERVICE_NAME: &str = "RoveIndex";
const SERVICE_DISPLAY: &str = "Rove Index";
const SERVICE_DESCRIPTION: &str = "按需为 Rove 读取 NTFS 目录总表与文件系统变更日志，用于全盘索引；只读元数据，不读文件内容。";
/// 服务进程监听的管道。
const PIPE_NAME: &str = r"\\.\pipe\rove_indexd";
/// 服务空闲多久自己退出（服务是按需启动的，下次要用时 Rove 会再拉起来）。
const IDLE_EXIT: Duration = Duration::from_secs(600);
/// 请求里一份路径最长多少字节（UTF-16 单元数）。
const MAX_TEXT: usize = 32 * 1024;
/// 等服务的管道出现最多多久（服务冷启动要几百毫秒）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

// SCM / 服务对象的访问位（windows-sys 里这些都是普通 u32）。
const SC_MANAGER_CONNECT: u32 = 0x0001;
const SERVICE_QUERY_STATUS: u32 = 0x0004;
const SERVICE_START: u32 = 0x0010;
const SERVICE_STOP: u32 = 0x0020;
const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0010;
const SERVICE_DISABLED: u32 = 0x0004;
const SERVICE_CONTROL_STOP: u32 = 0x0001;
const SERVICE_CONTROL_INTERROGATE: u32 = 0x0004;
const SERVICE_STOPPED: u32 = 0x0001;
const SERVICE_START_PENDING: u32 = 0x0002;
const SERVICE_RUNNING: u32 = 0x0004;
const SERVICE_ACCEPT_STOP: u32 = 0x0001;
const SC_STATUS_PROCESS_INFO: i32 = 0;
const DACL_SECURITY_INFORMATION: u32 = 0x0004;
const SDDL_REVISION_1: u32 = 1;
const TOKEN_QUERY: u32 = 0x0008;

/// 请求类型。
const REQ_BUILD: u8 = 1;
const REQ_CATCHUP: u8 = 2;

/// 自动化探针开关（`ROVE_PROBE_SERVICE=1`）。
fn probe_mode() -> bool {
    std::env::var_os("ROVE_PROBE_SERVICE").is_some()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// `%ProgramFiles%\Rove`：服务 exe 的落脚点（管理员可写、普通用户不可写）。
///
/// 用系统的已知文件夹接口取，而不是从 `System32` 往上退两级拼 —— Windows 装在
/// 别的盘、或者 Program Files 被改过位置时，后者会指到一个不存在（或者不该写）的
/// 目录。
fn install_dir() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath};
    let mut path: *mut u16 = std::ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_ProgramFiles,
            0,
            std::ptr::null_mut(),
            &mut path,
        )
    };
    if hr < 0 || path.is_null() {
        return None;
    }
    let mut len = 0usize;
    while unsafe { *path.add(len) } != 0 {
        len += 1;
    }
    let dir = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, len) });
    unsafe { LocalFree(path as _) };
    Some(PathBuf::from(dir).join("Rove"))
}

/// 服务 exe 的完整路径。
fn installed_exe() -> Option<PathBuf> {
    Some(install_dir()?.join("rove.exe"))
}

/// 当前进程所属用户的 SID 字符串（形如 `S-1-5-21-...`）。
fn current_user_sid() -> Option<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        unsafe { CloseHandle(token) };
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return None;
    }
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut str_sid: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut str_sid) } == 0 {
        return None;
    }
    let mut len = 0usize;
    while unsafe { *str_sid.add(len) } != 0 {
        len += 1;
    }
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(str_sid, len) });
    unsafe { LocalFree(str_sid as _) };
    Some(sid)
}

/// 把 SDDL 字符串转成安全描述符（调用方负责 `LocalFree`）。
fn sddl_to_sd(sddl: &str) -> Option<*mut std::ffi::c_void> {
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    let w = wide(sddl);
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) };
    (ok != 0).then_some(sd)
}

/// SCM 句柄 / 服务句柄的 RAII 包装。
struct Scm(HANDLE);
impl Drop for Scm {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn open_manager(access: u32) -> Option<Scm> {
    use windows_sys::Win32::System::Services::OpenSCManagerW;
    let h = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), access) };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(Scm(h))
    }
}

fn open_service(scm: HANDLE, access: u32) -> Option<Scm> {
    use windows_sys::Win32::System::Services::OpenServiceW;
    let name = wide(SERVICE_NAME);
    let h = unsafe { OpenServiceW(scm, name.as_ptr(), access) };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(Scm(h))
    }
}

/// 服务当前状态（`SERVICE_STOPPED` / `SERVICE_RUNNING` / ...），拿不到返回 `None`。
fn query_state(service: HANDLE) -> Option<u32> {
    use windows_sys::Win32::System::Services::{QueryServiceStatusEx, SERVICE_STATUS_PROCESS};
    let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0u32;
    let ok = unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    (ok != 0).then_some(status.dwCurrentState)
}

/// 装好的那份 exe 和正在跑的这一份是不是同一版（升级 Rove 之后 Program Files
/// 里那份会旧）。
///
/// 返回一句提示（该提示只在启动后说一次）；两人一致或者服务没装时为 `None`。
pub fn stale_notice() -> Option<&'static str> {
    let installed = installed_exe()?;
    let me = std::env::current_exe().ok()?;
    if installed == me || !installed.is_file() {
        return None;
    }
    let size_of = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let (a, b) = (size_of(&installed), size_of(&me));
    if a == 0 || a == b {
        return None;
    }
    Some("索引服务的程序还是旧版，请在设置里把「读 NTFS 目录总表」关掉再打开一次")
}

/// 服务是否**真的**还在。
///
/// 光看 `OpenService` 成不成功不够：`DeleteService` 之后记录会在「已标记删除」状态
/// 挂一阵子，那期间 `OpenService` 照样成功、`StartService` 却必然失败。真机上
/// 「卸载完再把开关拨回去」就是这么坏的：界面以为已经装着，于是既不去装、也没有
/// 任何权限提示，然后每次重建都退回逐层扫描。
///
/// `QueryServiceConfigW` 在标记删除的服务上会失败（1072），拿它当判据才准。
pub fn is_installed() -> bool {
    // 自动化探针：服务端在另一个进程里手动跑着，这里直接当它装好了。
    if probe_mode() {
        return true;
    }
    // 光有注册记录不算数：卸载后 SCM 记录能挂上一两分钟（真机上删完一百多秒后
    // 仍能 OpenService 成功，此时服务其实已经不存在了）。服务的 exe 是卸载时删掉
    // 的，拿它当伴生判据最直接 —— 没有 exe 的服务无论如何都起不来。
    if !installed_exe().map(|p| p.is_file()).unwrap_or(false) {
        return false;
    }
    const QUERY_CONFIG: u32 = 0x0001;
    let Some(scm) = open_manager(SC_MANAGER_CONNECT) else {
        return false;
    };
    let Some(svc) = open_service(scm.0, SERVICE_QUERY_STATUS | QUERY_CONFIG) else {
        return false;
    };
    use windows_sys::Win32::System::Services::{QueryServiceConfigW, QUERY_SERVICE_CONFIGW};
    let mut needed = 0u32;
    let ok = unsafe { QueryServiceConfigW(svc.0, std::ptr::null_mut(), 0, &mut needed) };
    if ok == 0
        && unsafe { GetLastError() }
            != windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
    {
        return false;
    }
    // 缓冲按 8 字节对齐分配：`QUERY_SERVICE_CONFIGW` 里有指针，用 `Vec<u8>`
    // 转结构体指针属于未定义行为（只是 x86 上碰巧能跑）。
    let words = (needed as usize).div_ceil(8).max(1);
    let mut buf = vec![0u64; words];
    let mut got = 0u32;
    let ok = unsafe {
        QueryServiceConfigW(
            svc.0,
            buf.as_mut_ptr().cast(),
            (words * 8) as u32,
            &mut got,
        )
    };
    if ok == 0 {
        return false;
    }
    let cfg = unsafe { &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
    // 关掉开关之后我们把服务设成禁用：那就不算“装着”。以前这里只看记录在不在，
    // 结果「关掉再打开」时界面以为装好了、既不去装也不提示，然后每次重建都退回
    // 逐层扫描（16:55:10 那次 `cannot start RoveIndex` 就是这么来的）。
    cfg.dwStartType != SERVICE_DISABLED
}

/// 装服务（必须在提权进程里调用）。可重复调用：已经装过就更新 exe 路径。
pub fn install() -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| format!("找不到自己的 exe：{e}"))?;
    let dir = install_dir().ok_or("找不到 Program Files")?;
    let target = dir.join("rove.exe");
    // 只停、**不删**：删掉再重建会撞上 SCM 的「已标记删除」（1072），而那个标记
    // 要等服务进程真的退出之后才消失。Arke 的安装也是「存在就原地改配置」
    //（`ChangeServiceConfigW`），只有卸载才删。
    stop_service();
    std::fs::create_dir_all(&dir).map_err(|e| format!("建目录失败：{e}"))?;
    if me != target {
        copy_with_retry(&me, &target).map_err(|e| format!("复制 exe 失败：{e}"))?;
    }

    let sid = current_user_sid().ok_or("拿不到当前用户的 SID")?;
    // 注册交给 `sc.exe`。
    //
    // 一开始是直接调 `CreateServiceW`，真机上一直返回 `ERROR_INVALID_PARAMETER`。
    // 原因是对 `lpdwtagid` 传了 `&mut tag`：那是「驱动器 / 文件系统驱动」用来取
    // 加载顺序组内编号的参数，普通服务应当传空 —— Arke 的 `CreateServiceW` 那几
    // 个位置全是 `None`，只有我们多给了一个指针。
    //
    // 现在走 `sc.exe`：参数格式（带空格的 exe 路径必须带引号这类）由它处理，
    // 失败时还能把 SCM 的原话写进日志，比一个光秃秃的错误码好排查。
    let bin = format!(
        "\"{}\" --index-service --owner {sid} --rovelog {}",
        target.display(),
        crate::app::log_level()
    );
    // 已经注册过就**原地改**：`sc config` 不动注册记录，也就没有「已标记删除」
    // 那个窗口。只有真的没有这个服务时才 `sc create`。
    let (configured, text) = run_sc(&[
        "config",
        SERVICE_NAME,
        "binPath=",
        &bin,
        "start=",
        "demand",
        "DisplayName=",
        SERVICE_DISPLAY,
    ]);
    if !configured {
        crate::logln!("service: sc config failed ({text}), creating instead");
        let mut last = String::new();
        let mut created = false;
        for attempt in 0..20 {
            let (ok, text) = run_sc(&[
                "create",
                SERVICE_NAME,
                "binPath=",
                &bin,
                "type=",
                "own",
                "start=",
                "demand",
                "error=",
                "normal",
                "DisplayName=",
                SERVICE_DISPLAY,
            ]);
            if ok {
                created = true;
                break;
            }
            last = text;
            crate::logln!("service: sc create attempt {attempt} failed: {last}");
            if attempt == 2 || attempt == 6 || attempt == 12 {
                kill_service_process();
            }
            std::thread::sleep(Duration::from_millis(700));
        }
        if !created {
            return Err(format!("注册服务失败：{last}"));
        }
    }
    let (ok, text) = run_sc(&["description", SERVICE_NAME, SERVICE_DESCRIPTION]);
    if !ok {
        crate::logln!("service: description not set: {text}");
    }

    // 服务对象只授予这个用户「启动 + 查询状态 + 读控制」，别的用户连启动都不行。
    let sddl = format!("D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;RPCCLCSWLOCRRC;;;{sid})S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)");
    if let Some(sd) = sddl_to_sd(&sddl) {
        const WRITE_DAC: u32 = 0x0004_0000;
        const READ_CONTROL: u32 = 0x0002_0000;
        if let Some(scm) = open_manager(SC_MANAGER_CONNECT) {
            if let Some(svc) = open_service(scm.0, WRITE_DAC | READ_CONTROL) {
                let ok = unsafe {
                    windows_sys::Win32::System::Services::SetServiceObjectSecurity(
                        svc.0,
                        DACL_SECURITY_INFORMATION,
                        sd,
                    )
                };
                if ok == 0 {
                    crate::logln!(
                        "service: SetServiceObjectSecurity failed ({})",
                        unsafe { GetLastError() }
                    );
                }
            }
        }
        unsafe { LocalFree(sd as _) };
    }

    // 权限收窄：服务只需要读目录，其余特权一律丢掉（Arke 同款做法）。
    // 以 SYSTEM 身份跑着、还带着一整套特权的进程，一旦被利用代价太大。
    restrict_privileges();

    // 复查一遍：注册调用成功但服务不可用不能算装好。
    if !is_installed() {
        return Err("服务注册后查不到（需要管理员权限）".to_string());
    }
    let _ = std::fs::write(
        dir.join("installed.txt"),
        target.as_os_str().to_string_lossy().as_bytes(),
    );
    crate::logln!("service: installed {SERVICE_NAME} -> {}", target.display());
    Ok(())
}

/// 把服务的特权表收缩到只剩 `SeChangeNotifyPrivilege`（遍历目录所需的最低一项）。
fn restrict_privileges() {
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
        SERVICE_REQUIRED_PRIVILEGES_INFOW,
    };
    const SERVICE_CHANGE_CONFIG: u32 = 0x0002;

    // 双 `\0` 结尾的多字符串表：只有一个 `SeChangeNotifyPrivilege`。
    let mut list: Vec<u16> = "SeChangeNotifyPrivilege".encode_utf16().collect();
    list.push(0);
    list.push(0);
    let info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: list.as_mut_ptr(),
    };
    let Some(scm) = open_manager(SC_MANAGER_CONNECT) else {
        return;
    };
    let Some(svc) = open_service(scm.0, SERVICE_CHANGE_CONFIG) else {
        return;
    };
    let ok = unsafe {
        ChangeServiceConfig2W(
            svc.0,
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            (&info as *const SERVICE_REQUIRED_PRIVILEGES_INFOW).cast(),
        )
    };
    if ok == 0 {
        crate::logln!(
            "service: cannot restrict privileges ({})",
            unsafe { GetLastError() }
        );
    }
}

/// 跑一次 `sc.exe`，返回（是否成功，输出文本）。
fn run_sc(args: &[&str]) -> (bool, String) {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("sc.exe")
        .args(args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    match output {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !err.is_empty() {
                text.push(' ');
                text.push_str(&err);
            }
            (out.status.success(), text)
        }
        Err(e) => (false, format!("cannot run sc.exe: {e}")),
    }
}

/// 直接结束残留的服务进程。
///
/// 注册记录只有在**服务进程退出**之后才会被 SCM 真正摘掉。我们的服务空闲自退，
/// 但只要它还活着（`sc stop` 碰到控制管道已断的 109 时什么也做不了），
/// `sc delete` 就只是打个标记，接下来十几分钟里 `sc create` 都会返回 1072。
fn kill_service_process() {
    use windows_sys::Win32::System::Services::{QueryServiceStatusEx, SERVICE_STATUS_PROCESS};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_TERMINATE,
    };

    let Some(scm) = open_manager(SC_MANAGER_CONNECT) else {
        return;
    };
    let Some(svc) = open_service(scm.0, SERVICE_QUERY_STATUS) else {
        return;
    };
    let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0u32;
    let ok = unsafe {
        QueryServiceStatusEx(
            svc.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if ok == 0 || status.dwProcessId == 0 {
        return;
    }
    const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;
    let process = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            0,
            status.dwProcessId,
        )
    };
    if process.is_null() || process == INVALID_HANDLE_VALUE {
        return;
    }
    crate::logln!(
        "service: terminating stale service process {}",
        status.dwProcessId
    );
    unsafe {
        TerminateProcess(process, 1);
        WaitForSingleObject(process, 5000);
        CloseHandle(process);
    }
}

/// 停掉旧服务（不删注册）。已经停了、或者压根没装过，都算成功。
fn stop_service() {
    use windows_sys::Win32::System::Services::{ControlService, SERVICE_STATUS};

    if let Some(scm) = open_manager(SC_MANAGER_CONNECT) {
        if let Some(svc) = open_service(scm.0, SERVICE_STOP | SERVICE_QUERY_STATUS) {
            if query_state(svc.0).is_some_and(|s| s != SERVICE_STOPPED) {
                let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
                unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) };
                if !wait_stopped(svc.0, Duration::from_secs(5)) {
                    // 控制管道断了（109）时 `ControlService` 什么也做不了，而服务进程
                    // 还在跑。注册记录会一直挂着，只能直接结束它。
                    kill_service_process();
                }
            }
        }
    }
}

/// 复制文件：目标可能正被旧的服务进程使用，重试到它放手（最多 5 秒）。
fn copy_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(e) => {
                if Instant::now() >= deadline {
                    return Err(e);
                }
                kill_service_process();
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// 等服务变成「已停止」。
fn wait_stopped(service: HANDLE, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match query_state(service) {
            Some(s) if s == SERVICE_STOPPED => return true,
            None => return false,
            _ => std::thread::sleep(Duration::from_millis(120)),
        }
    }
    false
}

/// 卸载服务（必须在提权进程里调用）。没装过也算成功。
pub fn uninstall() -> Result<(), String> {
    // 先停：`sc stop` 走服务的控制管道，管道断了（109）时它什么也做不了，
    // 而服务进程还在，注册记录会一直挂着 —— 这时直接结束进程。
    let (_, text) = run_sc(&["stop", SERVICE_NAME]);
    crate::logln!("service: sc stop: {text}");
    if let Some(scm) = open_manager(SC_MANAGER_CONNECT) {
        if let Some(svc) = open_service(scm.0, SERVICE_QUERY_STATUS) {
            if query_state(svc.0).is_some_and(|s| s != SERVICE_STOPPED) {
                kill_service_process();
            }
        }
    }
    // **不禁用不禁**：这里只把服务停掉、禁用、删掉 exe，注册记录留着。
    //
    // 真正的 `DeleteService` 不能做：删掉的记录会停在「已标记删除」状态，直到系统
    // 那边把它彻底摘掉（真机上能挂几分钟），这期间 `sc create` / `sc config` 一律
    // 返回 1072 —— 于是「关掉再打开」就永远装不回去、只能退回逐层扫描。
    // 留一个被禁用的注册记录没有任何副作用：没有 exe 它启动不了，`is_installed()`
    // 也因为 exe 不在而返回假。
    let (disabled, text) = run_sc(&["config", SERVICE_NAME, "start=", "disabled"]);
    if !disabled {
        crate::logln!("service: sc config start=disabled failed: {text}");
    }
    if let Some(dir) = install_dir() {
        // 服务进程刚被杀掉时 exe 可能还被映射着，删不掉；重试几次。
        let exe = dir.join("rove.exe");
        let mut removed = false;
        for _ in 0..10 {
            if !exe.exists() {
                removed = true;
                break;
            }
            kill_service_process();
            match std::fs::remove_file(&exe) {
                Ok(()) => {
                    removed = true;
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(300)),
            }
        }
        if !removed {
            crate::logln!("service: cannot delete {}", exe.display());
        }
        let _ = std::fs::remove_file(dir.join("installed.txt"));
        let _ = std::fs::remove_file(dir.join("rove.log"));
        let _ = std::fs::remove_dir(&dir);
    }
    crate::logln!("service: {SERVICE_NAME} uninstalled (registration kept, disabled)");
    Ok(())
}

// ---------------------------------------------------------------------------
// 请求编码：`kind(1) + full(1) + 配置路径 + 缓存目录`，路径用 UTF-16 单元数打头。
// ---------------------------------------------------------------------------

fn put_path(out: &mut Vec<u8>, path: Option<&Path>) {
    match path {
        Some(p) => {
            let units: Vec<u16> = p.as_os_str().encode_wide().collect();
            let n = units.len().min(MAX_TEXT);
            out.extend_from_slice(&(n as u32).to_le_bytes());
            for u in &units[..n] {
                out.extend_from_slice(&u.to_le_bytes());
            }
        }
        None => out.extend_from_slice(&0u32.to_le_bytes()),
    }
}

fn take_path(buf: &[u8], at: &mut usize) -> Option<Option<PathBuf>> {
    if *at + 4 > buf.len() {
        return None;
    }
    let n = u32::from_le_bytes(buf[*at..*at + 4].try_into().ok()?) as usize;
    *at += 4;
    if n > MAX_TEXT || *at + n * 2 > buf.len() {
        return None;
    }
    let units: Vec<u16> = buf[*at..*at + n * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    *at += n * 2;
    if units.is_empty() {
        Some(None)
    } else {
        Some(Some(PathBuf::from(String::from_utf16_lossy(&units))))
    }
}

fn encode(kind: u8, full: bool, config: Option<&Path>, cache: Option<&Path>) -> Vec<u8> {
    let mut out = vec![kind, u8::from(full)];
    put_path(&mut out, config);
    put_path(&mut out, cache);
    out
}

fn decode(buf: &[u8]) -> Option<(u8, bool, Option<PathBuf>, Option<PathBuf>)> {
    if buf.len() < 2 {
        return None;
    }
    let mut at = 2;
    let config = take_path(buf, &mut at)?;
    let cache = take_path(buf, &mut at)?;
    Some((buf[0], buf[1] != 0, config, cache))
}

/// 「用 MFT 建索引」的请求（`full` = 全量重扫，否则只补缺的盘）。
pub fn build_request(config: Option<&Path>, cache: Option<&Path>, full: bool) -> Vec<u8> {
    encode(REQ_BUILD, full, config, cache)
}

/// 「读变更日志追赶」的请求。
pub fn catchup_request(config: Option<&Path>, cache: Option<&Path>) -> Vec<u8> {
    encode(REQ_CATCHUP, false, config, cache)
}

// ---------------------------------------------------------------------------
// 客户端：拉起服务 + 管道往返
// ---------------------------------------------------------------------------

/// 确保服务在跑。普通权限即可（服务对象的 ACL 给了这个用户启动权）。
fn ensure_started() -> bool {
    use windows_sys::Win32::System::Services::StartServiceW;

    if probe_mode() {
        return true;
    }

    let Some(scm) = open_manager(SC_MANAGER_CONNECT) else {
        return false;
    };
    let Some(svc) = open_service(scm.0, SERVICE_START | SERVICE_QUERY_STATUS) else {
        return false;
    };
    if query_state(svc.0) == Some(SERVICE_RUNNING) {
        return true;
    }
    if unsafe { StartServiceW(svc.0, 0, std::ptr::null()) } != 0 {
        return true;
    }
    let code = unsafe { GetLastError() };
    code == ERROR_SERVICE_ALREADY_RUNNING || code == ERROR_SERVICE_NOT_ACTIVE
}

fn pipe_connect() -> Option<HANDLE> {
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_NONE, OPEN_EXISTING,
    };
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    let name = wide(PIPE_NAME);
    let h = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_NONE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(h)
    }
}

fn write_all(handle: HANDLE, bytes: &[u8]) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{FlushFileBuffers, WriteFile};
    let mut at = 0usize;
    while at < bytes.len() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                bytes[at..].as_ptr(),
                (bytes.len() - at) as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return false;
        }
        at += written as usize;
    }
    unsafe { FlushFileBuffers(handle) };
    true
}

fn read_exact(handle: HANDLE, mut need: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::Storage::FileSystem::ReadFile;
    let mut out = Vec::with_capacity(need);
    let mut buf = vec![0u8; 8192];
    while need > 0 {
        let want = need.min(buf.len());
        let mut got = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                want as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || got == 0 {
            return None;
        }
        out.extend_from_slice(&buf[..got as usize]);
        need -= got as usize;
    }
    Some(out)
}

fn read_frame(handle: HANDLE) -> Option<Vec<u8>> {
    let head = read_exact(handle, 4)?;
    let len = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
    if len > 1024 * 1024 {
        return None;
    }
    read_exact(handle, len)
}

fn write_frame(handle: HANDLE, body: &[u8]) -> bool {
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(body);
    write_all(handle, &frame)
}

/// 把一件活交给服务做，等它做完。
///
/// `on_tick` 每 250ms 调一次（服务建库时一块盘落一个文件，父进程趁等待把这些
/// 文件装上去，D 盘还在扫的时候 C 盘已经能搜到了）。返回 `None` = 服务不可用，
/// 调用方退回原位扫描。
pub fn run_job(payload: Vec<u8>, stop: &AtomicBool, on_tick: &mut dyn FnMut()) -> Option<String> {
    if !ensure_started() {
        crate::logln!("service: cannot start {SERVICE_NAME}");
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // 冷启动时管道要过几百毫秒才出现。连接要放在这里做 —— 在外面「探一下」
        // 会留下一串「连上就断」的空连接，服务端每条都要读一次才失败。
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            if let Some(handle) = pipe_connect() {
                let reply = if write_frame(handle, &payload) {
                    read_frame(handle)
                } else {
                    None
                };
                unsafe { CloseHandle(handle) };
                let _ = tx.send(reply);
                return;
            }
            if Instant::now() > deadline {
                crate::logln!("service: pipe did not appear in time");
                let _ = tx.send(None);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(reply)) => {
                if reply.is_empty() {
                    return None;
                }
                let code = reply[0];
                let text = String::from_utf8_lossy(&reply[1..]).to_string();
                if code == 0 {
                    crate::logln!("service: job finished{}{}", if text.is_empty() { "" } else { ": " }, text);
                    return Some(text);
                }
                crate::logln!("service: job failed (code {code}){}{}", if text.is_empty() { "" } else { ": " }, text);
                return None;
            }
            Ok(None) => {
                crate::logln!("service: connection dropped");
                return None;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // 服务的活叫不停：请求一旦发出去，那边就会建完整轮。这时**不能**
                // 半路放弃 —— 放弃只会留下一堆没人收的暂存文件，然后调用方再发起
                // 一轮，等于同一块盘被连扫两遍（真机日志里 6 秒内跑了两次全量）。
                // 所以这里只继续等，让调用方自己按轮次号决定收不收这份结果。
                let _ = stop;
                on_tick();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

// ---------------------------------------------------------------------------
// 服务端
// ---------------------------------------------------------------------------

/// 服务启动时记下的「谁装的」：管道 DACL 只允许这个用户。
static OWNER_SID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// 服务的停止标志（控制处理器置位）。
static STOP: AtomicBool = AtomicBool::new(false);
static STATUS_HANDLE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

/// 对外的「报告已停止」（空闲自退前调用）。
pub fn report_stopped() {
    report_status(SERVICE_STOPPED);
}

fn report_status(state: u32) {
    use windows_sys::Win32::System::Services::{SetServiceStatus, SERVICE_STATUS};
    let Some(handle) = STATUS_HANDLE.get() else {
        return;
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP } else { 0 },
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    unsafe { SetServiceStatus(*handle as HANDLE, &status) };
}

unsafe extern "system" fn control_handler(control: u32, _event: u32, _data: *mut std::ffi::c_void, _ctx: *mut std::ffi::c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP => {
            STOP.store(true, Ordering::Relaxed);
            // 平时阻塞在 ConnectNamedPipe 上，没法用一句「置标志」叫醒它。这里直接
            // 报告停止并退出进程：服务做的活只写暂存文件，下次建库会清掉，正式缓存
            // 一个字节都不会被破坏。
            report_status(SERVICE_STOPPED);
            std::process::exit(0);
        }
        SERVICE_CONTROL_INTERROGATE => {}
        _ => {}
    }
    0
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    use windows_sys::Win32::System::Services::RegisterServiceCtrlHandlerExW;
    let name = wide(SERVICE_NAME);
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control_handler), std::ptr::null_mut()) };
    if handle.is_null() {
        return;
    }
    let _ = STATUS_HANDLE.set(handle as isize);
    report_status(SERVICE_START_PENDING);
    report_status(SERVICE_RUNNING);

    // 空闲自退：服务是按需启动的，闲着就退出，不长期占内存。
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(30));
        if crate::search::service::idle_for() > IDLE_EXIT {
            // 先报告「已停止」再退出：直接退出会让 SCM 以为服务还在跑，
            // 之后 `sc stop` 会拿到 109（管道已断），卸载流程也跟着别扭。
            crate::search::service::report_stopped();
            std::process::exit(0);
        }
    });

    serve_loop();
    report_status(SERVICE_STOPPED);
}

/// 服务入口（`--index-service`）。返回进程退出码。
pub fn run_service() -> i32 {
    use windows_sys::Win32::System::Services::{StartServiceCtrlDispatcherW, SERVICE_TABLE_ENTRYW};

    // 服务进程不继承客户端的 `ROVE_LOG`：安装时把当时的级别写进命令行带过来，
    // 否则服务侧永远只有 L0，出问题时一个字的线索都没有。
    if let Some(i) = std::env::args().position(|a| a == "--rovelog") {
        if let Some(level) = std::env::args().nth(i + 1) {
            std::env::set_var("ROVE_LOG", level);
        }
    }
    if std::env::args().any(|a| a == "--probe") {
        // 探针：不进 SCM，直接在这个进程里跑管道服务器（自动化测试用）。
        if let Some(i) = std::env::args().position(|a| a == "--owner") {
            if let Some(sid) = std::env::args().nth(i + 1) {
                let _ = OWNER_SID.set(sid);
            }
        }
        crate::logln!("service: probe mode, serving on {PIPE_NAME}");
        serve_loop();
        return 0;
    }

    // `--owner` 是安装时写进服务命令行里的用户 SID。
    if let Some(i) = std::env::args().position(|a| a == "--owner") {
        if let Some(sid) = std::env::args().nth(i + 1) {
            let _ = OWNER_SID.set(sid);
        }
    }
    let name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_ptr() as *mut u16,
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        crate::logln!("service: StartServiceCtrlDispatcher failed ({code})");
        return 1;
    }
    0
}

/// 上一次请求的时刻（开机以来的毫秒数）。
static LAST_ACTIVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn mark_active() {
    LAST_ACTIVE.store(now_ms(), Ordering::Relaxed);
}

/// 距离上一次请求过了多久。
fn idle_for() -> Duration {
    let last = LAST_ACTIVE.load(Ordering::Relaxed);
    if last == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(now_ms().saturating_sub(last))
}

fn now_ms() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    unsafe { GetTickCount64() }
}

/// 服务主的管道循环：一次一个请求，做完再等下一条。
fn serve_loop() {
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;

    let name = wide(PIPE_NAME);
    // 管道只允许 SYSTEM、管理员和安装者连接：请求里带着「把索引写到哪个目录」，
    // 不能让别人驱使 SYSTEM 往任意位置写文件。
    let sid = OWNER_SID.get().cloned().unwrap_or_default();
    let sddl = if sid.is_empty() {
        "D:(A;;GA;;;SY)(A;;GA;;;BA)".to_string()
    } else {
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})")
    };
    let sd = sddl_to_sd(&sddl);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.unwrap_or(std::ptr::null_mut()),
        bInheritHandle: 0,
    };

    while !STOP.load(Ordering::Relaxed) {
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                &sa,
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            crate::logln!("service: CreateNamedPipe failed ({})", unsafe { GetLastError() });
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if connected == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
            unsafe { CloseHandle(handle) };
            continue;
        }
        if let Some(req) = read_frame(handle) {
            mark_active();
            let reply = handle_request(&req);
            write_frame(handle, &reply);
            mark_active();
        }
        unsafe {
            DisconnectNamedPipe(handle);
            CloseHandle(handle);
        }
    }
    if let Some(sd) = sd {
        unsafe { LocalFree(sd as _) };
    }
}

/// 只允许把索引写进某个用户的 AppData。
///
/// 服务以 SYSTEM 身份运行，而请求里的缓存目录由客户端指定 —— 不设限的话，本机
/// 任何同用户进程都能让它往 `System32` / `Program Files` 里写文件（内容虽然只是
/// 索引数据，仍然是在越权改受保护目录）。客户端传的一直是
/// `%LOCALAPPDATA%\Rove`，按这个形状卡住即可。
fn cache_dir_allowed(path: &Path) -> bool {
    if probe_mode() {
        return true;
    }
    let text = path.to_string_lossy().to_ascii_lowercase();
    text.contains(r"\appdata\") && !text.contains(r"\windows") && !text.contains(r"\program files")
}

fn reply(code: u8, text: &str) -> Vec<u8> {
    let mut out = vec![code];
    out.extend_from_slice(text.as_bytes());
    out
}

/// 服务端：把请求翻成一次子进程调用。
///
/// 服务自己不解析索引：交给自己的一份子进程，走的是早就验证过的那两条路径
/// （`--mft-index-build` / `--usn-catchup`）。子进程同样以 SYSTEM 身份运行，
/// 写出的文件继承缓存目录的 ACL，用户那边照常能改名、能删除。
fn handle_request(buf: &[u8]) -> Vec<u8> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let Some((kind, full, config, cache)) = decode(buf) else {
        return reply(1, "bad request");
    };
    // 正常情况用 Program Files 里那份；探针模式（服务端就是正在跑的这份 exe）
    // 退回到当前 exe。
    let exe = installed_exe()
        .filter(|p| p.is_file())
        .or_else(|| std::env::current_exe().ok().filter(|p| p.is_file()));
    let Some(exe) = exe else {
        return reply(1, "index helper missing");
    };
    let mut cmd = Command::new(exe);
    match kind {
        REQ_BUILD => {
            cmd.arg("--mft-index-build");
            if full {
                cmd.arg("--full");
            }
        }
        REQ_CATCHUP => {
            cmd.arg("--usn-catchup");
        }
        _ => return reply(1, "unknown request"),
    }
    if let Some(path) = config {
        cmd.arg("--config").arg(path);
    }
    if let Some(path) = cache {
        if !cache_dir_allowed(&path) {
            return reply(1, "cache path not allowed");
        }
        cmd.arg("--cache").arg(path);
    }
    // SERVICE 里没有控制台，子进程不设这个标志会挂一个不可见的控制台窗口。
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match cmd.status() {
        Ok(status) if status.success() => reply(0, ""),
        Ok(status) => reply(status.code().unwrap_or(1).clamp(0, 255) as u8, ""),
        Err(e) => reply(1, &format!("cannot start helper: {e}")),
    }
}
