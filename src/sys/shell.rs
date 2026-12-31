//! Windows 原生 Shell 设施：原生文件操作（复制/移动/删除）。

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::HWND;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, FOF_RENAMEONCOLLISION,
        FOF_WANTNUKEWARNING, FO_COPY, FO_DELETE,
        FO_MOVE, SHFILEOPSTRUCTW,
    };

    /// 主窗口 HWND（UI 线程写入，后台 Shell 操作线程读取）。
    /// 必须传给 SHFileOperationW：否则确认/进度对话框没有宿主窗口，
    /// 我们主窗不会被禁用——对话框里的回车会同时落回 Rove，
    /// 导致“永久删除后回车把删掉的文件夹打开”这类跨窗跳键。
    static OWNER_HWND: AtomicIsize = AtomicIsize::new(0);

    /// 登记主窗口 HWND（获取到后调用一次即可，也允许重复调用）。
    pub fn set_owner_hwnd(hwnd: isize) {
        if hwnd != 0 {
            OWNER_HWND.store(hwnd, Ordering::Relaxed);
        }
    }

    /// 正在显示模态系统对话框（确认框 / 清空回收站进度）。
    ///
    /// 这类对话框会把 UI 线程堵住，看门狗会误报「UI 线程无响应」并打 `!!`；
    /// 用户正在按确认框的时候不该记异常，所以给它一个豁免标记。
    static MODAL_DEPTH: AtomicIsize = AtomicIsize::new(0);

    pub fn modal_active() -> bool {
        MODAL_DEPTH.load(Ordering::Relaxed) > 0
    }

    /// RAII 标记：析构时自动减一，中途 return / panic 都不会漏掉。
    pub struct ModalGuard;

    impl Drop for ModalGuard {
        fn drop(&mut self) {
            MODAL_DEPTH.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn modal_guard() -> ModalGuard {
        MODAL_DEPTH.fetch_add(1, Ordering::Relaxed);
        ModalGuard
    }

    /// 取登记过的主窗口 HWND（0 = 还没登记）。
    pub fn current_owner_hwnd() -> isize {
        OWNER_HWND.load(Ordering::Relaxed)
    }

    /// 彻底删除回收站里的一组条目。
    ///
    /// 走回收站文件夹自己的 `delete` 动词，确认框由 Shell 弹——和资源管理器
    /// 右键「删除」完全同一条路，所以对话框长得一样。实现见 `menu::purge_recycle_items`。
    pub fn purge_items(paths: &[PathBuf], hwnd: isize) -> bool {
        if paths.is_empty() {
            return false;
        }
        // 确认框会把 UI 线程堵住（资源管理器也一样），先给看门狗打豁免。
        let _modal = modal_guard();
        crate::sys::menu::purge_recycle_items(paths, hwnd) > 0
    }

    /// 取当前可用宿主窗口：优先传入值，否则用登记过的全局值。
    fn owner_hwnd(hwnd: isize) -> HWND {
        if hwnd != 0 {
            return hwnd as HWND;
        }
        OWNER_HWND.load(Ordering::Relaxed) as HWND
    }

    /// 将路径列表转换为 Windows Shell 要求的多字符串双空结尾 (double null-terminated) 宽字符流。
    fn to_double_null_wide(paths: &[PathBuf]) -> Vec<u16> {
        let mut out = Vec::new();
        for p in paths {
            let s = p.to_string_lossy().replace('/', "\\");
            out.extend(s.encode_utf16());
            out.push(0); // 单项结尾 null
        }
        out.push(0); // 整体列表结尾 double-null
        out
    }

    /// 调用 Windows 原生 Shell 执行文件操作（弹窗进度条、同名覆盖确认、UAC 提权、支持 Ctrl+Z）。
    fn run_shell_op(
        op: u32,
        from: &[PathBuf],
        to: Option<&Path>,
        flags: u32,
        hwnd: isize,
    ) -> Result<bool, String> {
        if from.is_empty() {
            return Ok(true);
        }
        let from_wide = to_double_null_wide(from);
        let to_wide = to.map(|p| to_double_null_wide(&[p.to_path_buf()]));

        let pto: *const u16 = match to_wide {
            Some(ref v) => v.as_ptr(),
            None => std::ptr::null(),
        };

        let mut sh_op = SHFILEOPSTRUCTW {
            hwnd: owner_hwnd(hwnd),
            wFunc: op,
            pFrom: from_wide.as_ptr(),
            pTo: pto,
            fFlags: flags as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };

        let ret = unsafe { SHFileOperationW(&mut sh_op) };
        if ret != 0 {
            // 1223 = ERROR_CANCELLED：用户在确认框里点了「否」。
            // 这不是失败，不该在状态栏报错——资源管理器也不报。
            if ret == 1223 {
                return Ok(true);
            }
            return Err(format!("Shell 操作失败，错误代码: {ret}"));
        }
        // 返回是否被用户中途取消
        Ok(sh_op.fAnyOperationsAborted != 0)
    }

    pub fn shell_copy(from: &[PathBuf], dest_dir: &Path, hwnd: isize) -> Result<bool, String> {
        // 源就在目标目录里（同目录复制）：Shell 默认会认为「源和目标是同一个文件」
        // 并弹一个「The source and destination file names are the same」的错误框，
        // 用户只能点跳过/取消。加上 FOF_RENAMEONCOLLISION 后与资源管理器一致 ——
        // 直接生成「名称 - 副本」这样的新名字（zsdesk 用的是 IFileOperation 的
        // 同一个标志位）。跨目录复制不受影响，撞名仍由系统弹替换确认。
        let same_dir = !from.is_empty()
            && from.iter().all(|p| {
                p.parent().is_some_and(|parent| {
                    parent == dest_dir || crate::fs::dir::same_path_loose(parent, dest_dir)
                })
            });
        let mut flags = FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR;
        if same_dir {
            flags |= FOF_RENAMEONCOLLISION;
        }
        run_shell_op(FO_COPY, from, Some(dest_dir), flags, hwnd)
    }

    pub fn shell_move(from: &[PathBuf], dest_dir: &Path, hwnd: isize) -> Result<bool, String> {
        run_shell_op(
            FO_MOVE,
            from,
            Some(dest_dir),
            FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR,
            hwnd,
        )
    }

    /// 一条还原请求：回收站里的条目 + 它删除前所在的目录和名字。
    pub struct RestoreRequest {
        /// 条目在回收站里的 desktop-absolute parsing name（`trash` 的 `id`）。
        pub item: PathBuf,
        /// 删除前所在的目录。
        pub parent: PathBuf,
        /// 删除前的名字。
        pub name: std::ffi::OsString,
    }

    /// 还原回收站条目：走 `IFileOperation`（资源管理器「还原」内部就是它），
    /// 关键是**不设 `FOF_NO_UI`**。
    ///
    /// `trash` crate 的 `restore_all` 写死了 `FOF_NO_UI | FOFX_EARLYFAILURE`，
    /// 原位置有同名文件时只会静默失败；这里放开 UI，多个条目共用一个还原进度框，
    /// 冲突时由 Windows 弹「替换 / 跳过 / 比较文件信息」。
    ///
    /// **会阻塞**（进度框是模态的），调用方必须在后台线程上跑。
    /// 返回值只反映「有没有排队成功 / 整批操作有没有报错」，逐条的真实结果由
    /// 调用方按「条目还在不在回收站里」复核。
    /// 返回 `(用户在复制引擎里点了取消, 逐条结果)`。
    pub fn restore_recycle_items(
        requests: &[RestoreRequest],
        hwnd: isize,
    ) -> (bool, Vec<(PathBuf, Result<(), String>)>) {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{
            FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
            FOF_NOCONFIRMMKDIR,
        };

        // 后台线程：自己初始化成 STA（Shell 的进度框 / 复制引擎要求）。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
        }

        let wide = |text: &std::ffi::OsStr| -> Vec<u16> {
            text.encode_wide().chain(Some(0)).collect()
        };

        let op: IFileOperation = match unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        {
            Ok(op) => op,
            Err(e) => {
                let msg = format!("创建文件操作失败（0x{:08X}）", e.code().0 as u32);
                return (
                    false,
                    requests.iter().map(|r| (r.item.clone(), Err(msg.clone()))).collect(),
                );
            }
        };
        // 只关掉「是否新建文件夹」的确认框（原目录被删掉时才有；资源管理器也
        // 是不问的）。进度框、冲突框（替换 / 跳过 / 比较文件信息）一概保留。
        unsafe {
            let _ = op.SetOperationFlags(FOF_NOCONFIRMMKDIR);
            let _ = op.SetOwnerWindow(HWND(hwnd as *mut core::ffi::c_void));
        }

        let mut out: Vec<(PathBuf, Result<(), String>)> = Vec::with_capacity(requests.len());
        for request in requests {
            let queued = (|| -> windows::core::Result<()> {
                let item_wide = wide(request.item.as_os_str());
                let parent_wide = wide(request.parent.as_os_str());
                let name_wide = wide(&request.name);
                let src: IShellItem =
                    unsafe { SHCreateItemFromParsingName(PCWSTR(item_wide.as_ptr()), None) }?;
                let dest: IShellItem =
                    unsafe { SHCreateItemFromParsingName(PCWSTR(parent_wide.as_ptr()), None) }?;
                unsafe { op.MoveItem(&src, &dest, PCWSTR(name_wide.as_ptr()), None) }
            })();
            match queued {
                Ok(()) => out.push((request.item.clone(), Ok(()))),
                Err(e) => {
                    let msg = format!("排队还原失败（0x{:08X}）", e.code().0 as u32);
                    crate::logal!("!! [restore] {} 失败：{msg}", request.item.display());
                    out.push((request.item.clone(), Err(msg)));
                }
            }
        }

        let mut aborted = false;
        if out.iter().any(|(_, result)| result.is_ok()) {
            match unsafe { op.PerformOperations() } {
                Ok(()) => crate::logv!("[restore] Shell 还原完成 n={}", requests.len()),
                Err(e) => {
                    // 用户在进度框里点「取消」也走这里（HRESULT 是复制引擎的错误）。
                    let msg = format!("还原被中止（0x{:08X}）", e.code().0 as u32);
                    crate::logal!("!! [restore] {msg}");
                    for (_, result) in out.iter_mut() {
                        if result.is_ok() {
                            *result = Err(msg.clone());
                        }
                    }
                }
            }
            // 复制引擎自己的「用户取消」标记：只有它能区分「取消」和「失败」，
            // 两者的后果完全不同 —— 取消要把历史记录留着，失败要扔掉。
            aborted = matches!(unsafe { op.GetAnyOperationsAborted() }, Ok(flag) if flag.as_bool());
            if aborted {
                crate::logv!("[restore] 用户在还原进度框里点了取消");
            }
        }
        (aborted, out)
    }

    pub fn shell_delete(from: &[PathBuf], to_trash: bool, hwnd: isize) -> Result<bool, String> {
        let mut flags = 0u32;
        if to_trash {
            flags |= FOF_ALLOWUNDO;
        } else {
            // Shift+Delete：不设这个标志，系统会「一声不响」直接抹掉。
            // 设了才会弹「确实要永久删除此文件吗？」（和资源管理器一致）。
            flags |= FOF_WANTNUKEWARNING;
        }
        run_shell_op(FO_DELETE, from, None, flags, hwnd)
    }

    /// Shell 变更通知的注册句柄（`SHChangeNotifyRegister`）。
    ///
    /// 和目录级的 `FindFirstChangeNotification` 互补：那个只看「某个目录里面」，
    /// 而盘符增删、U 盘插拔、网络位置增删是 **Shell 命名空间**级事件，只有
    /// `SHChangeNotifyRegister` 会告诉你。注销必须在 `Drop` 里做，否则窗口
    /// 销毁后 Shell 还会往已失效的 HWND 发消息。
    pub struct ShellChangeWatch(Vec<u32>);

    impl Drop for ShellChangeWatch {
        fn drop(&mut self) {
            for id in self.0.drain(..) {
                unsafe {
                    windows_sys::Win32::UI::Shell::SHChangeNotifyDeregister(id);
                }
            }
        }
    }

    /// 本机所有**本地**盘的根（`C:\\`、`D:\\`…），不含网络盘 / 光驱。
    ///
    /// 每个盘都有自己的回收站目录 `<根>\\$Recycle.Bin\\<SID>`，而桌面上的
    /// 「回收站」是它们拼起来的视图 —— 只盯系统盘会漏掉其它盘的删除。
    /// 这里只做 `GetLogicalDrives` + `GetDriveTypeW`（都是内存操作，不碰磁盘），
    /// 真正的句柄创建交给后台线程。
    pub fn local_volume_roots() -> Vec<String> {
        // 常量按 WinBase.h 的数值写：windows-sys 没把这组 `DRIVE_*` 导出来。
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_FIXED: u32 = 3;
        const DRIVE_REMOTE: u32 = 4;
        const DRIVE_CDROM: u32 = 5;
        const DRIVE_RAMDISK: u32 = 6;

        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        let mut roots = Vec::new();
        for bit in 0..26u32 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let letter = (b'A' + bit as u8) as char;
            let root = format!("{letter}:\\");
            let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
            // 只查本机设备表，不产生网络 I/O。
            let kind =
                unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) };
            if kind == DRIVE_REMOTE || kind == DRIVE_CDROM {
                continue;
            }
            if kind == DRIVE_REMOVABLE || kind == DRIVE_FIXED || kind == DRIVE_RAMDISK {
                roots.push(root);
            }
        }
        roots
    }

    /// 当前用户的 SID 字符串（`S-1-5-21-…`）。
    ///
    /// 回收站的实际存储目录是 `<盘>:\\$Recycle.Bin\\<SID>`，目录名就是 SID。
    /// 回收站**空**的时候列不出任何条目，也就无从反推这个目录 —— 所以直接问令牌，
    /// 用来给空回收站挂文件系统监听。
    ///
    /// SID 的二进制布局很简单（1 字节版本 + 1 字节子计数 + 6 字节大端机构 ID +
    /// 若干个 u32 子项），自己格式化就不必为 `ConvertSidToStringSidW` 再开一个
    /// windows crate 的 feature。
    pub fn current_user_sid() -> Option<String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{
            GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        unsafe {
            let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                let _ = CloseHandle(token);
                return None;
            }
            // 用 u64 当底层缓冲区：`TOKEN_USER` / `SID` 需要 8 字节对齐，
            // `Vec<u8>` 只保证 1 字节，强转指针属于未定义行为。
            let words = (needed as usize).div_ceil(8).max(1);
            let mut buf = vec![0u64; words];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            );
            let _ = CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            format_sid(user.User.Sid)
        }
    }

    /// `PSID` → `S-1-5-21-…`。
    unsafe fn format_sid(sid: *mut core::ffi::c_void) -> Option<String> {
        if sid.is_null() {
            return None;
        }
        let bytes = sid as *const u8;
        let revision = *bytes;
        let count = *bytes.add(1) as usize;
        if count > 15 {
            return None;
        }
        // 机构 ID：6 字节大端。
        let mut authority: u64 = 0;
        for i in 0..6 {
            authority = (authority << 8) | *bytes.add(2 + i) as u64;
        }
        let mut out = format!("S-{revision}-{authority}");
        let subs = bytes.add(8) as *const u32;
        for i in 0..count {
            let value = std::ptr::read_unaligned(subs.add(i));
            out.push('-');
            out.push_str(&value.to_string());
        }
        Some(out)
    }

    /// 把「驱动器增删 / 介质插拔 / 网络位置变化 / 服务器断连」注册到窗口消息上。
    ///
    /// 以桌面为注册根（`fRecursive = TRUE`）：这些事件都发生在命名空间顶层，
    /// 不需要逐个盘符注册。注册成功后 Shell 会以 `WM_APP + n` 的形式投递，
    /// 载荷要用 [`read_shell_change`] 解（`SHCNRF_NewDelivery` 模式）。
    pub fn watch_drive_changes(hwnd: isize, message: u32) -> Option<ShellChangeWatch> {
        use windows_sys::Win32::UI::Shell::{
            CSIDL_DESKTOP, SHCNE_DRIVEADD, SHCNE_DRIVEREMOVED, SHCNE_MEDIAINSERTED,
            SHCNE_MEDIAREMOVED, SHCNE_NETSHARE, SHCNE_NETUNSHARE, SHCNE_RENAMEFOLDER,
            SHCNE_RENAMEITEM, SHCNE_SERVERDISCONNECT, SHCNE_UPDATEDIR, SHCNE_UPDATEIMAGE,
            SHCNE_UPDATEITEM,
        };

        let events = SHCNE_DRIVEADD
            | SHCNE_DRIVEREMOVED
            | SHCNE_MEDIAINSERTED
            | SHCNE_MEDIAREMOVED
            | SHCNE_NETSHARE
            | SHCNE_NETUNSHARE
            | SHCNE_SERVERDISCONNECT
            | SHCNE_UPDATEDIR
            | SHCNE_UPDATEITEM
            | SHCNE_UPDATEIMAGE
            // 重命名：桌面根 + 递归，收到的是「旧 PIDL + 新 PIDL」成对载荷，
            // 唯一能**确定**「这个旧路径变成了哪个新路径」的来源（别的通道都只能猜）。
            | SHCNE_RENAMEITEM
            | SHCNE_RENAMEFOLDER;
        register_shell_watch(
            hwnd,
            CSIDL_DESKTOP as i32,
            events,
            message,
            "驱动器 / 网络位置",
        )
    }

    /// 通用的 `SHChangeNotifyRegister`：以 `csidl` 指向的命名空间节点为根，
    /// `fRecursive = TRUE`，载荷用 `SHCNRF_NewDelivery` 模式投递。
    fn register_shell_watch(
        hwnd: isize,
        csidl: i32,
        events: u32,
        message: u32,
        what: &str,
    ) -> Option<ShellChangeWatch> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{
            SHChangeNotifyEntry, SHChangeNotifyRegister, SHGetSpecialFolderLocation,
            SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_ShellLevel,
        };

        let mut pidl: *mut windows_sys::Win32::UI::Shell::Common::ITEMIDLIST =
            std::ptr::null_mut();
        let hr = unsafe { SHGetSpecialFolderLocation(hwnd as _, csidl, &mut pidl) };
        if hr < 0 || pidl.is_null() {
            crate::logv!("[shell] 取 {what} 的 PIDL 失败（0x{hr:08X}）");
            return None;
        }
        // SHChangeNotifyRegister 会自己复制一份 PIDL，所以这里可以立刻释放。
        let entries = [SHChangeNotifyEntry { pidl, fRecursive: 1 }];
        let sources = SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery;
        let id = unsafe {
            SHChangeNotifyRegister(
                hwnd as _,
                sources,
                events as i32,
                message,
                entries.len() as i32,
                entries.as_ptr(),
            )
        };
        unsafe { CoTaskMemFree(Some(pidl as *const core::ffi::c_void)) };
        if id == 0 {
            crate::logv!("[shell] {what} 的通知注册失败（SHChangeNotifyRegister）");
            return None;
        }
        crate::logln!("[shell] 已注册{what}变更通知 id={id} msg=0x{message:X}");
        Some(ShellChangeWatch(vec![id]))
    }

    /// 待处理的「改名」对（旧路径 → 新路径），由 [`take_renames`] 取走。
    ///
    /// 上限 64 条：一次选中多文件批量改名也就几十条，超出说明没人消费，
    /// 与其无限涨不如丢掉最旧的（丢的后果只是那次改名没跟上选中，不影响正确性）。
    static RENAMES: std::sync::Mutex<Vec<(std::path::PathBuf, std::path::PathBuf)>> =
        std::sync::Mutex::new(Vec::new());

    /// 取走并清空待处理的改名对。
    pub fn take_renames() -> Vec<(std::path::PathBuf, std::path::PathBuf)> {
        let mut guard = match RENAMES.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *guard)
    }

    /// PIDL → 路径（`SHGetPathFromIDListW`）。失败（虚拟项 / 网络位置）返回 None。
    ///
    /// 缓冲给不够时它返回 0，和「这个 PIDL 没有文件系统路径」分不开 —— 所以
    /// 失败就加长重试一次，直到 `MAX_LONG_PATH` 级别再放弃。
    unsafe fn pidl_path(
        pidl: *const windows_sys::Win32::UI::Shell::Common::ITEMIDLIST,
    ) -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        if pidl.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 260];
        loop {
            if windows_sys::Win32::UI::Shell::SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) == 0 {
                if buf.len() >= 32768 {
                    return None;
                }
                buf.resize(buf.len() * 4, 0);
                continue;
            }
            let len = buf.iter().position(|&c| c == 0)?;
            return Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
                &buf[..len],
            )));
        }
    }

    /// 解一条 Shell 变更通知，返回事件码（`SHCNE_*`）。0 = 无法解出。
    ///
    /// 重命名事件顺手把「旧路径 → 新路径」放进 [`RENAMES`]：这条通道是唯一
    /// 能确定新旧对应关系的地方（目录信号只说「变了」，mtime 更是什么都不知道）。
    ///
    /// `SHCNRF_NewDelivery` 模式下必须先 `SHChangeNotification_Lock` 取载荷、
    /// 再 `Unlock`，否则 Shell 的这条通知不会被回收（会一直堆着）。
    pub fn read_shell_change(wparam: usize, lparam: isize) -> i32 {
        use windows_sys::Win32::UI::Shell::{
            SHChangeNotification_Lock, SHChangeNotification_Unlock,
        };
        let mut pidls: *mut *mut windows_sys::Win32::UI::Shell::Common::ITEMIDLIST =
            std::ptr::null_mut();
        let mut event: i32 = 0;
        let lock = unsafe {
            SHChangeNotification_Lock(
                wparam as *mut core::ffi::c_void,
                lparam as u32,
                &mut pidls,
                &mut event,
            )
        };
        if lock.is_null() {
            return 0;
        }
        // 重命名：载荷是成对的两个 PIDL（旧、新）。
        if event == windows_sys::Win32::UI::Shell::SHCNE_RENAMEITEM as i32
            || event == windows_sys::Win32::UI::Shell::SHCNE_RENAMEFOLDER as i32
        {
            let pair = unsafe {
                if pidls.is_null() || (*pidls).is_null() {
                    None
                } else {
                    let old = pidl_path(*pidls);
                    let new = pidl_path(*pidls.add(1));
                    old.zip(new)
                }
            };
            if let Some(pair) = pair {
                if let Ok(mut guard) = RENAMES.lock() {
                    if guard.len() >= 64 {
                        guard.remove(0);
                    }
                    guard.push(pair);
                }
            }
        }
        unsafe { SHChangeNotification_Unlock(lock) };
        event
    }

    /// 让系统资源管理器打开父目录并选中目标，不走可能回调 Rove 的 Shell 窗口查找。
    pub fn reveal_in_explorer(path: &Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;

        std::process::Command::new("explorer.exe")
            .raw_arg(explorer_select_arg(path)?)
            .spawn()?;
        Ok(())
    }

    /// Explorer 要求 /select,"路径"。用 arg 传整串时，空格会让 Rust 连 /select, 一起加引号。
    pub(super) fn explorer_select_arg(path: &Path) -> std::io::Result<std::ffi::OsString> {
        use std::ffi::OsString;

        // raw_arg 不做转义；拒绝可能截断路径或提前结束引号的输入。
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.is_empty() || bytes.contains(&b'"') || bytes.contains(&0) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut arg = OsString::from("/select,\"");
        // 地址栏允许相对路径和正斜杠。按 Rove 的工作目录展开，不查磁盘、不跟随链接。
        if path.is_relative() || bytes.contains(&b'/') {
            arg.push(std::path::absolute(path)?);
        } else {
            arg.push(path);
        }
        arg.push("\"");
        Ok(arg)
    }

    /// 用默认程序打开一个文件 / 文件夹 / 脚本。
    ///
    /// 直接检查 `ShellExecuteExW` 的返回值和 `GetLastError`，避免通过 PowerShell
    /// 间接启动时丢失没有关联程序、需要提权等错误。
    pub fn shell_open(path: &Path) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let mut file: Vec<u16> = path.as_os_str().encode_wide().collect();
        file.push(0);
        let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
        // 工作目录必须是**文件自己所在的那个文件夹**。资源管理器就是这么做的：
        // 脚本里的 `.\venv\Scripts\activate`、`.\python.exe xxx.py` 这些相对路径
        // 全靠它。留空的话子进程继承 Rove 自己的当前目录（一般是装的目录），
        // 相对路径全指错地方，脚本一声不响地失败——表现就是「双击没反应」。
        let mut workdir: Vec<u16> = path
            .parent()
            .map(|d| d.as_os_str().encode_wide().chain([0]).collect())
            .unwrap_or_default();

        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // NOASYNC：调用线程有消息循环（UI 线程），Shell 不会把工作丢到后台
        // 然后立刻返回成功——那样错误码就永远拿不到了。
        // NO_UI：失败时不要系统模态框（它会卡住调用线程），错误交给状态栏。
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.hwnd = owner_hwnd(0);
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        if !workdir.is_empty() {
            info.lpDirectory = workdir.as_mut_ptr();
        }
        info.nShow = SW_SHOWNORMAL;
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok != 0 {
            return Ok(());
        }
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        Err(describe_shell_error(code))
    }

    /// 用系统默认浏览器打开一个 URL（更新提示的「打开发布页」）。
    ///
    /// 不能拿 [`shell_open`] 凑：那是按**文件路径**处理的，会去算所在目录当工作
    /// 目录，`https://…` 的 parent 是 `https:/host`，Shell 直接报错。
    pub fn open_url(url: &str) -> Result<(), String> {
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(format!("不是 http(s) 地址：{url}"));
        }
        let mut file: Vec<u16> = url.encode_utf16().chain([0]).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.hwnd = owner_hwnd(0);
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_mut_ptr();
        info.nShow = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut info) } != 0 {
            return Ok(());
        }
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        Err(describe_shell_error(code))
    }

    /// 拖拽时认作「程序」的扩展名：`.exe .com .bat .cmd`。
    ///
    /// `.lnk` 不在这里：它是壳，得先解出目标再看（见 [`shortcut_launch_info`]）。
    /// `.ps1 / .py / .vbs / .msi` 也不认 —— 它们靠文件关联，拖上去的语义含糊。
    pub fn is_launch_program(path: &Path) -> bool {
        matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref(),
            Some("exe") | Some("com") | Some("bat") | Some("cmd") | Some("ps1") | Some("vbs")
        )
    }

    /// 脚本类「程序」要用的宿主进程：`.ps1` → `powershell.exe`，`.vbs` → `wscript.exe`。
    ///
    /// 不能靠 `.ps1` 的文件关联去「打开」：默认机器上 `.ps1` 关联到记事本，
    /// 拖文件上去只会把脚本当文本打开、路径参数全丢掉。这里显式指定宿主，
    /// 返回 (宿主 exe, 要排在参数最前面的那一段)。
    ///
    /// 不加 `-ExecutionPolicy Bypass`：执行策略是用户/管理员的安全设置，
    /// 被策略拦下时把 PowerShell 自己的报错原样交给用户，比我们偷偷绕过要诚实。
    pub fn script_host(program: &Path) -> Option<(PathBuf, String)> {
        let ext = program
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())?;
        let script = quote_launch_arg(&program.to_string_lossy());
        match ext.as_str() {
            "ps1" => Some((
                PathBuf::from("powershell.exe"),
                format!("-NoProfile -File {script}"),
            )),
            "vbs" => Some((PathBuf::from("wscript.exe"), script)),
            _ => None,
        }
    }

    /// 是不是快捷方式（`.lnk`）。
    pub fn is_shortcut(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    }

    /// 按 `CommandLineToArgvW` 的规则给一个参数加引号。
    ///
    /// 不只是「两头加引号」：反斜杠只有在引号前面才是转义字符，所以
    /// 引号前的反斜杠要翻倍，而结尾的 `\` 会把收尾引号吃掉、也必须翻倍
    /// （`C:\` 这种根目录传给脚本时要写成 `"C:\\"`）。不做这一步，
    /// 带空格或反斜杠的路径会被程序当成好几个参数。
    pub fn quote_launch_arg(text: &str) -> String {
        let needs_quotes = text.is_empty()
            || text
                .chars()
                .any(|c| c == ' ' || c == '\t' || c == '"');
        if !needs_quotes {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for c in text.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\', backslashes));
                    out.push(c);
                    backslashes = 0;
                }
            }
        }
        out.extend(std::iter::repeat_n('\\', backslashes * 2));
        out.push('"');
        out
    }

    /// 拼出「程序 + 拖过来的文件」的命令行参数。
    ///
    /// `extra` 是快捷方式自带的参数（放在前面，和被拖文件保持「先自带、后追加」
    /// 的资源管理器行为一致）。
    pub fn build_launch_args(paths: &[PathBuf], extra: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        let extra = extra.trim();
        if !extra.is_empty() {
            parts.push(extra.to_string());
        }
        for p in paths {
            parts.push(quote_launch_arg(&p.to_string_lossy()));
        }
        parts.join(" ")
    }

    /// 用指定程序打开一批文件（把路径当参数传过去）。
    ///
    /// 走 `ShellExecuteExW` 而不是 `CreateProcessW`：`.bat / .cmd` 靠关联
    /// 由 `cmd.exe` 起一个**新控制台窗口**，脚本里的 `echo` / `pause` 才有地方
    /// 显示；自己拼 `cmd /c` 很容易顺手带上无窗口标志，脚本就跑成静默的了。
    ///
    /// 会碰磁盘、可能弹 UAC，调用方必须在后台线程上跑。
    pub fn shell_launch_with(program: &Path, args: &str, workdir: Option<&Path>) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let mut file: Vec<u16> = program.as_os_str().encode_wide().collect();
        file.push(0);
        let mut params: Vec<u16> = args.encode_utf16().collect();
        params.push(0);
        // 工作目录：快捷方式自己的「起始位置」优先，否则用程序所在目录。
        // 脚本里的相对路径（`call .\activate.bat`、`auto-editor` 找同目录工具）
        // 全靠它；留空会继承 Rove 的当前目录。
        let dir = workdir
            .filter(|d| !d.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| program.parent().map(Path::to_path_buf));
        let mut workdir_w: Vec<u16> = dir
            .as_ref()
            .map(|d| d.as_os_str().encode_wide().chain([0]).collect())
            .unwrap_or_default();

        let mut run = |verb: &str| -> u32 {
            let verb_w: Vec<u16> = verb.encode_utf16().chain([0]).collect();
            let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
            info.hwnd = owner_hwnd(0);
            info.lpVerb = verb_w.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = params.as_ptr();
            if !workdir_w.is_empty() {
                info.lpDirectory = workdir_w.as_mut_ptr();
            }
            info.nShow = SW_SHOWNORMAL;
            let ok = unsafe { ShellExecuteExW(&mut info) };
            if ok != 0 {
                return 0;
            }
            unsafe { windows_sys::Win32::Foundation::GetLastError() }
        };

        let code = run("open");
        if code == 0 {
            return Ok(());
        }
        // 需要提权的程序（要求管理员清单）会回 740；资源管理器这时弹 UAC。
        const ERROR_ELEVATION_REQUIRED: u32 = 740;
        if code == ERROR_ELEVATION_REQUIRED {
            let code = run("runas");
            if code == 0 {
                return Ok(());
            }
            return Err(describe_shell_error(code));
        }
        Err(describe_shell_error(code))
    }

    /// 快捷方式的「目标 + 自带参数 + 起始位置」。
    ///
    /// 「打开目标位置」只要目标路径；拖到 `.lnk` 上要用它打开时，自带的参数
    /// 和起始位置也得一起带过去（否则 `code.exe --new-window` 这类链接会走样）。
    pub fn shortcut_launch_info(link_path: &Path) -> Result<(PathBuf, String, Option<PathBuf>), String> {
        let bits = read_shortcut(link_path)?;
        Ok((bits.target, bits.args, bits.workdir))
    }

    /// 显示 Shell 条目的「属性」对话框。
    ///
    /// 回收站条目传入的是 `SIGDN_DESKTOPABSOLUTEPARSING`（Shell parsing name），
    /// 不是磁盘上存在的文件路径：先 `SHParseDisplayName` 换成绝对 PIDL，再用
    /// `SEE_MASK_INVOKEIDLIST` 调用 `properties` 动词。这样由回收站自己的 Shell
    /// 扩展提供属性页（原位置 / 删除时间），而不是显示 `$R` 临时文件的属性。
    pub fn show_properties(parsing_name: &Path) -> Result<(), String> {
        invoke_verb_on_idlist(parsing_name, "properties", "属性", false)
    }

    /// 弹系统「打开方式…」选择器。
    ///
    /// 走 Shell 的 `openas` 动词：跟资源管理器右键「打开方式…」拉起来的是同一个
    /// 对话框（Win10/11 是 `OpenWith.exe`），能选已注册程序，也能「在电脑上查找
    /// 其他应用」。**默认关联改不了**：Windows 禁止程序写 UserChoice，「始终使用」
    /// 那个勾选只能由系统对话框自己落盘。
    pub fn show_open_with(path: &Path) -> Result<(), String> {
        invoke_verb_on_idlist(path, "openas", "「打开方式」", false)
    }

    /// 用「默认编辑器」打开文件。
    ///
    /// 优先走 Shell 的 `edit` 动词 —— 资源管理器右键「编辑」就是它，登记过编辑器的
    /// 关联（`.vbs` / `.cmd` / `.bat`，或用户给 VS Code 加过 edit 动词的）都会照办。
    ///
    /// 干净系统上很多类型**根本没有** `edit` 动词（实测 `.txt` / `.ps1` / `.md` /
    /// `.json` 都没有），这时退回系统自带的记事本。不能退回关联的 `open`：
    /// `.ps1` 的 open 关联有可能把脚本**执行**起来，那不是「编辑」。
    pub fn edit_file(path: &Path) -> Result<(), String> {
        // 静默调用：没有 `edit` 关联时 Shell 默认会弹一个「没有关联的应用」
        // 错误框，用户点掉才轮到我们的记事本兜底 —— 那个框纯属噪音
        // （SEE_MASK_FLAG_NO_UI 只抑制它的 UI，失败照样能拿到错误码）。
        if invoke_verb_on_idlist(path, "edit", "「编辑」", true).is_ok() {
            return Ok(());
        }
        let exe = Path::new("notepad.exe");
        let args = quote_launch_arg(&path.to_string_lossy());
        shell_launch_with(exe, &args, None)
    }

    /// 后台解析「打开目标位置」：返回直接目标及该条目是否还在。符号链接即使
    /// 叫 *.lnk 也不按快捷方式打开；A → B → 失效目标时仍然能选中 B。
    pub fn link_target(link: &Path) -> Result<(PathBuf, bool), String> {
        let target = if is_shortcut(link)
            && !std::fs::symlink_metadata(link).map_err(|e| e.to_string())?.is_symlink()
        {
            read_shortcut(link)?.target
        } else {
            std::fs::read_link(link)
                .and_then(|stored| symlink_target_path(link, &stored))
                .map_err(|e| e.to_string())?
        };
        let exists = match std::fs::symlink_metadata(&target) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.to_string()),
        };
        Ok((target, exists))
    }

    /// 相对目标以链接所在目录为基准；Windows 的 read_link 还可能返回扩展路径。
    /// 转成列表使用的盘符 / UNC 写法，保留不能去前缀的卷 GUID 等特殊路径。
    pub(super) fn symlink_target_path(link: &Path, target: &Path) -> std::io::Result<PathBuf> {
        let path = link.parent().unwrap_or(Path::new("")).join(target);
        if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            // 扩展前缀去掉后，普通 Win32 路径可能被截断或指向不同的条目。
            if rest.encode_utf16().count() >= 260
                || rest.split('\\').any(|part| part.ends_with(['.', ' ']))
            {
                return Ok(path);
            }
            let plain = if let Some(share) = rest.strip_prefix(r"UNC\") {
                PathBuf::from(format!(r"\\{share}"))
            } else if rest.as_bytes().get(1) == Some(&b':') {
                PathBuf::from(rest)
            } else {
                return Ok(path);
            };
            // 例如 DOS 设备名，规范化后不一定仍是原来的文件。
            if std::path::absolute(&plain).is_ok_and(|p| p.as_os_str() == plain.as_os_str()) {
                return Ok(plain);
            }
            return Ok(path);
        }
        std::path::absolute(path)
    }

    /// 快捷方式里记的三样东西：目标、自带参数、起始位置。
    struct ShortcutBits {
        target: PathBuf,
        args: String,
        workdir: Option<PathBuf>,
    }

    /// 读 `.lnk`（COM + 磁盘，后台线程专用）。
    fn read_shortcut(link_path: &Path) -> Result<ShortcutBits, String> {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::Interface as _;
        use windows::core::PCWSTR;
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

        /// 读一段以 NUL 结尾的字符串（`GetArguments` 之类没有长度返回值）。
        fn wide_to_string(buf: &[u16]) -> String {
            let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len])
        }

        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let result = (|| -> Result<ShortcutBits, String> {
            let link: IShellLinkW =
                unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| format!("创建 Shell 链接失败（0x{:08X}）", e.code().0 as u32))?;
            let file: IPersistFile = link
                .cast()
                .map_err(|_| "Shell 链接不支持 IPersistFile".to_string())?;
            let wide: Vec<u16> = link_path.as_os_str().encode_wide().chain([0]).collect();
            unsafe { file.Load(PCWSTR(wide.as_ptr()), windows::Win32::System::Com::STGM_READ) }
                .map_err(|e| format!("读取快捷方式失败（0x{:08X}）", e.code().0 as u32))?;
            let mut buf = [0u16; 1024];
            let mut find = unsafe { std::mem::zeroed() };
            // RAWPATH：拿记录里的原路径，不去做「按名字在磁盘上搜一遍」的解析，
            // 免得在慢盘上卡好几秒；存不存在由调用方判断。
            // 参数是 u32（SLGP_FLAGS 只是指定位掩码的枚举）。
            unsafe { link.GetPath(&mut buf, &mut find, SLGP_RAWPATH.0 as u32) }
                .map_err(|e| format!("解析快捷方式目标失败（0x{:08X}）", e.code().0 as u32))?;
            let text = wide_to_string(&buf);
            if text.is_empty() {
                return Err("这个快捷方式没有记录目标".to_string());
            }
            // 有些 .lnk 存的是带环境变量的形式（%SystemRoot%\…），这里展开它。
            let expanded = expand_env(&text);
            let target = PathBuf::from(expanded.unwrap_or(text));
            // 参数和起始位置是「可选」的：读失败就当没有，不影响用目标打开。
            let mut args_buf = [0u16; 1024];
            let args = unsafe { link.GetArguments(&mut args_buf) }
                .map(|_| wide_to_string(&args_buf))
                .unwrap_or_default();
            let mut dir_buf = [0u16; 1024];
            let workdir = unsafe { link.GetWorkingDirectory(&mut dir_buf) }
                .ok()
                .map(|_| wide_to_string(&dir_buf))
                .filter(|d| !d.is_empty())
                .map(PathBuf::from);
            Ok(ShortcutBits { target, args, workdir })
        })();
        if initialized {
            unsafe { CoUninitialize() };
        }
        result
    }

    /// 展开 `%VAR%` 形式的路径（不进注册表，只查进程环境变量）。
    fn expand_env(text: &str) -> Option<String> {
        if !text.contains('%') {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('%') else {
                out.push_str(&rest[start..]);
                return Some(out);
            };
            let name = &after[..end];
            match std::env::var(name) {
                Ok(value) => out.push_str(&value),
                // 认不出来的变量原样保留，别把路径拼坏。
                Err(_) => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Some(out)
    }

    /// 把路径解析成绝对 PIDL，再用 `SEE_MASK_INVOKEIDLIST` 调一个 Shell 动词。
    ///
    /// 走 IDList 而不是 `lpFile`：回收站的条目只有 parsing name（`$R` 临时文件
    /// 的真实路径不存在），只有 PIDL 这条路能让回收站自己的 Shell 扩展接住。
    fn invoke_verb_on_idlist(
        parsing_name: &Path,
        verb_name: &str,
        what: &str,
        silent: bool,
    ) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        // COM 用项目已启用 feature 的 `windows` crate；Shell 结构体用 `windows-sys`
        // 的 POD 定义（windows-sys 未启用 Win32_System_Com）。
        use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
        use windows_sys::Win32::UI::Shell::{
            Common::ITEMIDLIST, ShellExecuteExW, SHParseDisplayName, SEE_MASK_FLAG_NO_UI,
            SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        unsafe {
            // UI 线程可能已初始化 COM；重复调用返回 S_FALSE / RPC_E_CHANGED_MODE，
            // 都不影响 ShellExecuteEx 按当前线程模型工作。
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
        }
        let mut name: Vec<u16> = parsing_name.as_os_str().encode_wide().collect();
        name.push(0);
        let verb: Vec<u16> = verb_name.encode_utf16().chain([0]).collect();
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut attrs: u32 = 0;
        unsafe {
            let hr = SHParseDisplayName(
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut pidl,
                0,
                &mut attrs,
            );
            if hr != 0 || pidl.is_null() {
                return Err(format!("无法解析 Shell 条目（HRESULT 0x{:08X}）", hr as u32));
            }
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_INVOKEIDLIST;
            if silent {
                // 失败时别让 Shell 弹自己的错误框：调用方有兜底（记事本）。
                info.fMask |= SEE_MASK_FLAG_NO_UI;
            }
            info.hwnd = owner_hwnd(0);
            info.lpVerb = verb.as_ptr();
            info.lpIDList = pidl.cast();
            info.nShow = SW_SHOWNORMAL;
            let ok = ShellExecuteExW(&mut info);
            CoTaskMemFree(Some(pidl as *const std::ffi::c_void));
            if ok == 0 {
                return Err(format!("Shell 未能执行{what}"));
            }
        }
        Ok(())
    }

    /// 给一组目标建快捷方式（`.lnk`）。
    ///
    /// `to_desktop = true` → 全建到桌面；否则建在各自所在目录。
    /// `suffix` 是文件名里的那半截（「<名字> - 快捷方式.lnk」），跟界面语言走。
    /// 会碰磁盘 + COM，调用方必须放到后台线程上跑。
    pub fn create_shortcuts(
        paths: &[PathBuf],
        to_desktop: bool,
        suffix: &str,
    ) -> Result<usize, String> {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

        if paths.is_empty() {
            return Err("没有选中项".into());
        }
        let desktop = if to_desktop {
            Some(desktop_dir()?)
        } else {
            None
        };
        // 线程上可能已经初始化过 COM（S_FALSE 也算成功，要配对 CoUninitialize）；
        // 只有真的初始化成功才反初始化，否则会把别人的引用计数弄乱。
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let mut made = 0usize;
        let mut last_err = String::new();
        for target in paths {
            match unsafe { make_one_shortcut(target, desktop.as_deref(), suffix) } {
                Ok(_) => made += 1,
                Err(e) => last_err = e,
            }
        }
        if initialized {
            unsafe { CoUninitialize() };
        }
        if made == 0 {
            return Err(if last_err.is_empty() {
                "没有可创建的目标".to_string()
            } else {
                last_err
            });
        }
        Ok(made)
    }

    /// 桌面目录的真实文件路径（不是虚拟命名空间）。
    fn desktop_dir() -> Result<PathBuf, String> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Desktop};

        unsafe {
            let raw = SHGetKnownFolderPath(&FOLDERID_Desktop, Default::default(), None)
                .map_err(|e| format!("拿不到桌面路径（0x{:08X}）", e.code().0 as u32))?;
            let text = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0 as *const std::ffi::c_void));
            if text.is_empty() {
                return Err("拿不到桌面路径".to_string());
            }
            Ok(PathBuf::from(text))
        }
    }

    /// 建一个 `.lnk`，返回落盘路径。
    unsafe fn make_one_shortcut(
        target: &Path,
        desktop: Option<&Path>,
        suffix: &str,
    ) -> Result<PathBuf, String> {
        use windows::core::{Interface, PCWSTR};
        use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

        fn wide(p: &Path) -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt as _;
            p.as_os_str().encode_wide().chain([0]).collect()
        }

        let dir = desktop
            .map(|d| d.to_path_buf())
            .or_else(|| target.parent().map(|p| p.to_path_buf()))
            .ok_or_else(|| "找不到目标所在文件夹".to_string())?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.to_string_lossy().into_owned());
        // 盘符根（`C:\`）没有 file_name，整串里有 `:` `\` 这些非法字符，
        // 不换掉的话 IPersistFile::Save 会直接失败。换成 `_` 至少能建出来。
        let name: String = name
            .chars()
            .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        // 资源管理器的命名规则：「<原名> - 快捷方式.lnk」，重名就加「(2)」。
        let stem = format!("{name} - {suffix}");
        let mut link_path = dir.join(format!("{stem}.lnk"));
        let mut n = 2u32;
        while link_path.exists() {
            if n > 999 {
                return Err("同名快捷方式太多了".to_string());
            }
            link_path = dir.join(format!("{stem} ({n}).lnk"));
            n += 1;
        }

        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("创建 Shell 链接失败（0x{:08X}）", e.code().0 as u32))?;
        let target_w = wide(target);
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| format!("设置快捷方式目标失败（0x{:08X}）", e.code().0 as u32))?;
        // 可执行文件双击时资源管理器会把工作目录设成它所在文件夹，这里跟着一致
        // （否则程序会以 %SystemRoot%\System32 之类的目录为工作目录启动）。
        if !target.is_dir() {
            if let Some(parent) = target.parent() {
                let parent_w = wide(parent);
                let _ = link.SetWorkingDirectory(PCWSTR(parent_w.as_ptr()));
            }
        }
        let file: IPersistFile = link
            .cast()
            .map_err(|_| "Shell 链接不支持 IPersistFile".to_string())?;
        let link_w = wide(&link_path);
        file.Save(PCWSTR(link_w.as_ptr()), true)
            .map_err(|e| format!("写入快捷方式失败（0x{:08X}）", e.code().0 as u32))?;
        Ok(link_path)
    }

    /// `ShellExecuteExW` 的错误码 → 人话。
    ///
    /// 这些码值来自 WinError.h。刻意不把原始数字塞给用户，
    /// 只在后面附上，方便排查。
    fn describe_shell_error(code: u32) -> String {
        let reason = match code {
            2 => "找不到这个文件（可能刚被移动或删除）",
            3 => "找不到这个路径（上级文件夹可能已不存在）",
            5 => "拒绝访问：权限不够，或文件被占用",
            15 => "驱动器不存在（U 盘拔了 / 网络位置掉线）",
            31 => "设备未就绪",
            32 => "文件被其他程序占用",
            1155 => "这种文件没有默认打开方式，请先设置文件关联",
            1223 => "操作已取消",
            740 => "这个操作需要管理员权限",
            _ => "系统没能执行这个操作",
        };
        format!("{reason}（错误 {code}）")
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
#[allow(dead_code)]
mod imp {
    use std::path::{Path, PathBuf};

    pub fn set_owner_hwnd(_hwnd: isize) {}

    pub fn current_owner_hwnd() -> isize {
        0
    }

    pub fn shell_open(_path: &Path) -> Result<(), String> {
        Err("原生 Shell 操作仅在 Windows 支持".into())
    }

    pub fn purge_items(paths: &[PathBuf], _hwnd: isize) -> bool {
        let Ok(items) = trash::os_limited::list() else {
            return false;
        };
        let hit: Vec<_> = items
            .into_iter()
            .filter(|it| {
                paths.iter().any(|p| {
                    std::path::Path::new(&it.id) == p.as_path()
                        || it.original_path().as_path() == p.as_path()
                })
            })
            .collect();
        if hit.is_empty() {
            return true;
        }
        trash::os_limited::purge_all(hit).is_ok()
    }

    pub fn modal_active() -> bool {
        false
    }


    pub struct ModalGuard;

    pub fn modal_guard() -> ModalGuard {
        ModalGuard
    }
    pub fn shell_copy(
        _from: &[PathBuf],
        _dest_dir: &Path,
        _hwnd: isize,
    ) -> Result<bool, String> {
        Err("原生 Shell 操作仅在 Windows 支持".into())
    }
    pub fn shell_move(
        _from: &[PathBuf],
        _dest_dir: &Path,
        _hwnd: isize,
    ) -> Result<bool, String> {
        Err("原生 Shell 操作仅在 Windows 支持".into())
    }
    /// 非 Windows：只为让上层代码能编译（真正的还原只有 Windows 有）。
    pub struct RestoreRequest {
        pub item: PathBuf,
        pub parent: PathBuf,
        pub name: std::ffi::OsString,
    }

    pub fn restore_recycle_items(
        requests: &[RestoreRequest],
        _hwnd: isize,
    ) -> (bool, Vec<(PathBuf, Result<(), String>)>) {
        (
            false,
            requests
                .iter()
                .map(|r| (r.item.clone(), Err("当前平台不支持还原".to_string())))
                .collect(),
        )
    }

    pub fn shell_delete(
        _from: &[PathBuf],
        _to_trash: bool,
        _hwnd: isize,
    ) -> Result<bool, String> {
        Err("原生 Shell 操作仅在 Windows 支持".into())
    }
    pub fn show_properties(_parsing_name: &Path) -> Result<(), String> {
        Err("属性对话框仅在 Windows 支持".into())
    }
    pub fn show_open_with(_path: &Path) -> Result<(), String> {
        Err("「打开方式」对话框仅在 Windows 支持".into())
    }
    pub fn edit_file(_path: &Path) -> Result<(), String> {
        Err("「编辑」仅在 Windows 支持".into())
    }
    pub fn create_shortcuts(
        _paths: &[PathBuf],
        _to_desktop: bool,
        _suffix: &str,
    ) -> Result<usize, String> {
        Err("创建快捷方式仅在 Windows 支持".into())
    }
    pub fn link_target(_link_path: &Path) -> Result<(PathBuf, bool), String> {
        Err("解析快捷方式仅在 Windows 支持".into())
    }
    /// 非 Windows 没有「拖到程序上用程序打开」这套，一律不认。
    pub fn is_launch_program(_path: &Path) -> bool {
        false
    }
    pub fn is_shortcut(_path: &Path) -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use imp::*;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn explorer_select_quotes_only_the_absolute_target() {
        for (path, expected) in [
            (r"C:\Work\notes.txt", r#"/select,"C:\Work\notes.txt""#),
            (r"C:\My Work\目录 名", r#"/select,"C:\My Work\目录 名""#),
            (r"\\server\share\甲,乙.txt", r#"/select,"\\server\share\甲,乙.txt""#),
            (r"C:/Work/子目录/a b.txt", r#"/select,"C:\Work\子目录\a b.txt""#),
        ] {
            assert_eq!(imp::explorer_select_arg(Path::new(path)).unwrap(), expected);
        }
        let relative = Path::new(r".\My Work\notes.txt");
        let full = std::env::current_dir().unwrap().join(r"My Work\notes.txt");
        assert_eq!(
            imp::explorer_select_arg(relative).unwrap(),
            imp::explorer_select_arg(&full).unwrap()
        );
    }

    #[test]
    fn explorer_select_preserves_windows_names_and_rejects_invalid_input() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let path = Path::new(r"C:\资料").join(OsString::from_wide(&[0xd800, 32, 0xdfff]));
        let mut expected = OsString::from("/select,\"");
        expected.push(&path);
        expected.push("\"");
        assert_eq!(imp::explorer_select_arg(&path).unwrap(), expected);
        for invalid in ["", "C:\\bad\"name", "C:\\bad\0name"] {
            let err = imp::explorer_select_arg(Path::new(invalid)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn symlink_target_is_relative_to_its_own_parent_and_uses_list_paths() {
        let link = Path::new(r"C:\资料\链接\别名.txt");
        for (stored, expected) in [
            (r"..\真实 目录\原件.txt", r"C:\资料\真实 目录\原件.txt"),
            (r".\本地目录", r"C:\资料\链接\本地目录"),
            (r"D:\别处\目录", r"D:\别处\目录"),
            (r"\\?\D:\别处\目标.lnk", r"D:\别处\目标.lnk"),
            (r"\\?\UNC\server\share\目标", r"\\server\share\目标"),
            (r"\\?\D:\资料\目标.", r"\\?\D:\资料\目标."),
            (r"\\?\D:\带空格 \目标", r"\\?\D:\带空格 \目标"),
            (r"\\?\Volume{abc}\目标", r"\\?\Volume{abc}\目标"),
        ] {
            let target = imp::symlink_target_path(link, Path::new(stored)).unwrap();
            assert_eq!(target, Path::new(expected), "{stored}");
            assert_eq!(target.parent(), Path::new(expected).parent());
        }
        let long = PathBuf::from(format!(r"\\?\D:\{}目标", r"长目录\".repeat(80)));
        assert_eq!(imp::symlink_target_path(link, &long).unwrap(), long);
    }

    /// 目录联接走同一条 read_link 路径，且不要求开发者模式或管理员权限。
    #[test]
    fn link_target_stops_at_a_dangling_directory_link() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("rove-link-chain-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("links");
        fs::create_dir(&dir).unwrap();
        let make_link = |name: &str, target: &str| {
            let output = std::process::Command::new("cmd.exe")
                .current_dir(&dir)
                .args(["/d", "/c", "mklink", "/j", name, target])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        make_link("middle", "missing");
        make_link("alias.lnk", "middle");
        let alias = dir.join("alias.lnk");
        let middle = dir.join("middle");
        assert_eq!(link_target(&alias).unwrap(), (middle.clone(), true));
        assert_eq!(link_target(&middle).unwrap(), (dir.join("missing"), false));

        let entries = crate::fs::dir::try_list_directory(&dir).unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            assert!(entry.is_dir && entry.is_symlink == Some(true));
            assert!(entry.dir_size_loaded && entry.dir_size_deferred);
        }
        // 补回目标。递归搜索和体积统计都不该把联接的内容再算一遍。
        fs::create_dir(dir.join("missing")).unwrap();
        fs::write(dir.join(r"missing\alias-child"), b"1234").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let size = crate::fs::dir::calculate_dir_size(&middle, &stop);
        let mut scan = crate::search::index::DeepScan::new(&root, "alias");
        let mut hits = Vec::new();
        while !scan.is_done() {
            hits.extend(scan.next_batch(10));
        }
        assert_eq!(hits.len(), 2, "目标中的文件只能通过真实目录命中一次");
        let hit = hits.iter().find(|h| h.entry.path == alias).unwrap();
        assert!(hit.entry.is_dir && hit.entry.is_symlink == Some(true));
        assert!(hits.iter().any(|h| h.entry.path == dir.join(r"missing\alias-child")));
        let local = crate::search::jump::search("alias", Some(&dir));
        assert!(local.iter().any(|h| h.path == alias && h.is_local));
        fs::remove_dir(alias).unwrap();
        fs::remove_dir(middle).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(size, (0, true), "不能把联接的目标算进体积");
    }

    /// 真建一个 `.lnk` 再解回目标路径：验证 COM 那条链是通的。
    #[test]
    fn shortcut_target_round_trips() {
        let dir = std::env::temp_dir().join(format!("rove-lnk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let target = dir.join("target-file.txt");
        std::fs::write(&target, b"x").expect("写目标文件");
        // 建快捷方式不带扩展名参数：让它按默认后缀自己落到目录里。
        create_shortcuts(&[target.clone()], false, " - 快捷方式").expect("建快捷方式");
        let link = std::fs::read_dir(&dir)
            .expect("读目录")
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            })
            .expect("找不到生成的 .lnk");
        let (got, exists) = link_target(&link).expect("解析快捷方式");
        assert!(exists);
        assert_eq!(
            got.to_string_lossy().to_lowercase(),
            target.to_string_lossy().to_lowercase()
        );
        // 目标删掉之后仍然要能解析出路径，给出明确的缺失提示。
        std::fs::remove_file(&target).expect("删目标");
        let (gone, exists) = link_target(&link).expect("目标不在也要解析出来");
        assert!(!exists);
        assert_eq!(
            gone.to_string_lossy().to_lowercase(),
            target.to_string_lossy().to_lowercase()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 参数引号必须按 `CommandLineToArgvW` 的规则来，不然带空格 / 反斜杠的
    /// 路径到了脚本里会被拆成好几个参数（`%~1` 只剩半截路径）。
    #[test]
    fn launch_args_are_quoted_for_command_line_to_argv() {
        // 没有特殊字符就不加引号。
        assert_eq!(quote_launch_arg(r"C:\a\b.mp4"), r"C:\a\b.mp4");
        // 有空格：整段加引号。
        assert_eq!(quote_launch_arg(r"C:\my file.mp4"), "\"C:\\my file.mp4\"");
        // 结尾反斜杠会把收尾引号转义掉，必须翻倍。
        assert_eq!(
            quote_launch_arg("C:\\dir with space\\"),
            "\"C:\\dir with space\\\\\""
        );
        // 内嵌引号前面垫一个反斜杠。
        assert_eq!(quote_launch_arg("a\"b c"), "\"a\\\"b c\"");
        // 空串要写成一对引号，否则这个参数会整个消失。
        assert_eq!(quote_launch_arg(""), "\"\"");
    }

    #[test]
    fn build_launch_args_puts_shortcut_args_first() {
        let paths = vec![
            PathBuf::from(r"C:\a b\one.mp4"),
            PathBuf::from(r"D:\two.mp4"),
        ];
        assert_eq!(
            build_launch_args(&paths, " --new-window "),
            "--new-window \"C:\\a b\\one.mp4\" D:\\two.mp4"
        );
        // 没有自带参数时不留前导空格。
        assert_eq!(build_launch_args(&paths[1..], "   "), r"D:\two.mp4");
    }

    #[test]
    fn launch_program_whitelist() {
        for name in ["a.exe", "a.EXE", "a.bat", "a.CMD", "a.com", "a.ps1", "a.VBS"] {
            assert!(is_launch_program(Path::new(name)), "{name} 应该认作程序");
        }
        for name in ["a.lnk", "a.txt", "a.msi", "a"] {
            assert!(!is_launch_program(Path::new(name)), "{name} 不该认作程序");
        }
        assert!(is_shortcut(Path::new("x.LNK")));
        assert!(!is_shortcut(Path::new("x.exe")));
    }

    /// 脚本类目标要换成显式宿主，并且脚本路径排到参数最前面。
    #[test]
    fn scripts_get_an_explicit_host() {
        let (host, prefix) = script_host(Path::new(r"D:\work\build.ps1")).unwrap();
        assert_eq!(host, PathBuf::from("powershell.exe"));
        // 没有空格就不用加引号（`quote_launch_arg` 的规则）。
        assert_eq!(prefix, r"-NoProfile -File D:\work\build.ps1");

        let (host, prefix) = script_host(Path::new(r"C:\a\b.vbs")).unwrap();
        assert_eq!(host, PathBuf::from("wscript.exe"));
        assert_eq!(prefix, r"C:\a\b.vbs");

        assert!(script_host(Path::new("a.exe")).is_none());
        assert!(script_host(Path::new("a.txt")).is_none());
    }
}
