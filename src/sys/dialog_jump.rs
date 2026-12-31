//! 系统通用文件对话框（`#32770`）探测、路径逆向提取与原生跳转驱动。
//!
//! 核心原理：
//! 1. 后台监听前台焦点窗口，探测打开/另存为通用对话框；
//! 2. 从对话框地址栏（`ToolbarWindow32`）逆向读取当前目录路径；
//! 3. 向对话框文件名框（`0x480` / `0x47C`）写入目标路径并发送 `IDOK`，驱动系统原生跳转。
//!
//! 非 Windows 平台提供安全空实现（stub）。

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::core::w;
    use windows_sys::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows_sys::Win32::UI::Controls::EM_SETSEL;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EnumChildWindows, FindWindowExW, GetAncestor, GetClassNameW, GetDlgCtrlID,
        GetDlgItem, GetForegroundWindow, GetMessageW, GetParent, GetSystemMetrics, GetWindowLongW, GetWindowRect,
        GetWindowThreadProcessId, IsChild, IsIconic, IsWindow, IsWindowVisible,
        PostMessageW, SendMessageTimeoutW, SetForegroundWindow, SMTO_ABORTIFHUNG, SMTO_BLOCK,
        SM_CYSCREEN, TranslateMessage, BN_CLICKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_SYSTEM_FOREGROUND, GA_ROOT, GWL_EXSTYLE, IDOK, WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH,
        WM_SETTEXT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WINEVENT_OUTOFCONTEXT,
    };

    use crate::{logln, logv};

    static CURRENT_DIALOG: AtomicIsize = AtomicIsize::new(0);

    /// 我们最近亲手把这个对话框跳到过的目录：(句柄, 所属进程, 目录, 时刻)。
    ///
    /// 地址栏在虚拟位置（"此电脑 > 文档"）时只给一个**叶子名**，不是绝对路径；
    /// 这时唯一可靠的事实就是「刚才我们自己把它跳到了哪里」。
    /// 带上 pid 是因为窗口句柄会被系统复用：只认句柄会把上一个对话框的目录
    /// 套到新对话框上。
    static LAST_NAV: std::sync::Mutex<Option<(isize, u32, PathBuf, std::time::Instant)>> =
        std::sync::Mutex::new(None);

    /// 「解析不出当前目录」这条日志只对每个对话框记一次：
    /// 它挂在每次按键触发的刷新里，不去重会刷屏。
    static ROOT_FAIL_LOGGED: AtomicIsize = AtomicIsize::new(0);

    /// 登记 Slint 搜索吸附窗的句柄，防止自我监听引发死循环（抢焦点 → 误判失焦 → 隐藏）。
    static JUMP_WINDOW_HWND: AtomicIsize = AtomicIsize::new(0);

    /// 登记吸附窗 HWND，供事件钩子识别自隐藏边界。
    pub fn register_jump_window(hwnd: isize) {
        JUMP_WINDOW_HWND.store(hwnd, Ordering::SeqCst);
    }

    /// 忘掉当前吸附的对话框。
    ///
    /// 吸附窗是被「我们自己」隐藏的时候必须调一下：否则钩子那边仍认为
    /// 「已经吸附在那个对话框上」，之后同一个对话框再也不会触发 show
    /// （poll 直接 return，钩子只走「仅跟随位置」分支），吸附窗就永久消失。
    pub fn forget_current_dialog() {
        CURRENT_DIALOG.store(0, Ordering::SeqCst);
    }

    /// 前台窗口是否属于本进程（吸附窗、主窗口等自身 UI）。
    ///
    /// 用进程归属判断而不是句柄比对：`show()` 之后 `window_handle()` 可能尚未就绪，
    /// 吸附窗 HWND 的登记会静默失败；此时若只靠句柄比对，吸附窗自己抢到前台会被
    /// 误判成「对话框失焦」→ 隐藏 + 清空输入，造成 hide/show 抖动、输入被吃掉。
    fn is_own_window(hwnd: HWND) -> bool {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != std::process::id() {
            return false;
        }
        // 核心修复：如果是 Rove 自己弹出的原生文件对话框，放行，允许吸附
        if probe_file_dialog(hwnd) {
            return false;
        }
        true
    }

    fn get_class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }

    /// 判定是否是系统 UI 浮层（如语言栏、输入法候选框），避免切换输入法时误判失焦隐藏吸附窗。
    fn is_system_ui_window(hwnd: HWND) -> bool {
        let class = get_class_name(hwnd);
        if class == "Shell_TrayWnd"
            || class == "NotifyIconOverflowWindow"
            || class == "MSCTFIME UI"
            || class == "IME"
            || class == "IMECompositionUI"
            || class == "CicMarshalWnd"
            || class == "Windows.UI.Core.CoreWindow"
            || class == "XamlExplorerHostIslandWindow" // Win11 输入法/系统弹窗
            || class == "tipband"
            || class == "TextInputHost" // Win11 候选框/输入法浮层
            || class == "Windows.UI.Composition.DesktopWindowContentBridge"
            || class == "Microsoft.UI.Content.DesktopChildSiteBridge"
            || class == "ImeUiWnd" // 常见输入法 UI 容器
            || class == "Shell_InputSwitchTopLevelWindow" // 核心修复：输入法切换提示浮层
        {
            return true;
        }

        // 核心新增：针对 #32770 对话框，直接看标题。属性页通常叫 “xxx 属性” 或 “xxx Properties”
        if class == "#32770" {
            let title = get_window_text(hwnd);
            if title.contains("属性") || title.ends_with("Properties") {
                return true;
            }
        }

        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if !root.is_null() {
            let root_class = get_class_name(root);
            if root_class == "Shell_TrayWnd" || root_class == "NotifyIconOverflowWindow" {
                return true;
            }
        }

        // 备用判断：无激活属性的工具窗口
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW) != 0 && (ex_style & WS_EX_NOACTIVATE) != 0 {
            return true;
        }
        false
    }

    /// 跨进程同步发消息，目标进程卡死时最多等 `timeout` 毫秒（失败返回 None）。
    ///
    /// 读写其它进程的子控件只能用消息；而裸 `SendMessage` 在目标挂起时会无限阻塞，
    /// 本模块的探测又被主线程 500ms 轮询调用，必须加超时以免拖死 UI。
    fn send_sync(hwnd: HWND, msg: u32, wparam: usize, lparam: LPARAM, timeout: u32) -> Option<usize> {
        let mut result: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                msg,
                wparam,
                lparam,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                timeout,
                &mut result as *mut usize,
            )
        };
        if ok != 0 {
            Some(result)
        } else {
            None
        }
    }

    /// 读取控件文本。
    ///
    /// 关键：文件名框是**其它进程**的子控件，`GetWindowText(Length)` 的文档化行为是对
    /// 跨进程子控件一律返回 0 / 空串（防止目标进程挂起时拖死调用方）。用它会导致永远
    /// 误判「文件名为空」，进而还原逻辑被整段跳过。跨进程读取必须发 WM_GETTEXT。
    fn get_window_text(hwnd: HWND) -> String {
        try_window_text(hwnd).unwrap_or_default()
    }

    // 读不到和读到空串不同：拿不到原输入时不能清空它，超时也不代表跳转成功。
    fn try_window_text(hwnd: HWND) -> Option<String> {
        let len = send_sync(hwnd, WM_GETTEXTLENGTH, 0, 0, 100)?;
        if len == 0 {
            return Some(String::new());
        }
        // 不接受超出 Windows 路径长度上限的控件内容，更不能保存截断的原输入。
        if len > 32_767 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        let cap = buf.len();
        let copied = send_sync(hwnd, WM_GETTEXT, cap, buf.as_mut_ptr() as LPARAM, 100)?;
        (copied < cap).then(|| String::from_utf16_lossy(&buf[..copied]))
    }

    /// 写入控件文本，返回是否写入成功（读回校验：僵尸句柄 / 只读控件会失败）。
    fn set_window_text(hwnd: HWND, text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        if send_sync(hwnd, WM_SETTEXT, 0, wide.as_ptr() as LPARAM, 200).unwrap_or(0) == 0 {
            return false;
        }
        // 严格比对（忽略结尾反斜杠）：避免 "C:\foo" 把 "C:\foobar" 误判为写入成功
        try_window_text(hwnd)
            .is_some_and(|got| got.trim_end_matches('\\') == text.trim_end_matches('\\'))
    }

    // 检查、接管、释放共用一把锁，避免旧线程退出时清掉新跳转的状态。
    static NAV_STARTED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    const NAV_TIMEOUT: Duration = Duration::from_secs(20);

    fn is_navigating() -> bool {
        NAV_STARTED
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < NAV_TIMEOUT)
    }

    struct NavGuard(Instant);
    impl NavGuard {
        fn acquire() -> Option<Self> {
            let mut active = NAV_STARTED.lock().unwrap();
            if active.is_some_and(|t| t.elapsed() < NAV_TIMEOUT) {
                return None;
            }
            let started = Instant::now();
            *active = Some(started);
            Some(Self(started))
        }

        fn current(&self) -> bool {
            self.0.elapsed() < NAV_TIMEOUT && *NAV_STARTED.lock().unwrap() == Some(self.0)
        }
    }

    impl Drop for NavGuard {
        fn drop(&mut self) {
            let mut active = NAV_STARTED.lock().unwrap();
            if *active == Some(self.0) {
                *active = None;
            }
        }
    }

    /// 递归扫描收集到的候选控件（按可靠性从高到低）。
    #[derive(Default)]
    struct ScanCtx {
        /// 控件 ID == 0x0480 的 Edit（文件名编辑框，最稳定）
        id_edit: HWND,
        /// 位于控件 ID == 0x047C 的 ComboBox 内的 Edit
        id_combo_edit: HWND,
        /// 任意 ComboBox 内的 Edit
        combo_edit: HWND,
        /// 任意 Edit（最后兜底）
        any_edit: HWND,
    }

    unsafe extern "system" fn scan_tree(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut ScanCtx);
        if get_class_name(hwnd) == "Edit" && is_usable(hwnd) {
            if ctx.any_edit.is_null() {
                ctx.any_edit = hwnd;
            }
            if GetDlgCtrlID(hwnd) == 0x0480 && ctx.id_edit.is_null() {
                ctx.id_edit = hwnd;
            }
            // 父级为 ComboBox / ComboBoxEx32 时，极可能就是文件名框
            let parent = GetParent(hwnd);
            if !parent.is_null() {
                let pclass = get_class_name(parent);
                if pclass == "ComboBox" || pclass == "ComboBoxEx32" {
                    if ctx.combo_edit.is_null() {
                        ctx.combo_edit = hwnd;
                    }
                    if GetDlgCtrlID(parent) == 0x047C && ctx.id_combo_edit.is_null() {
                        ctx.id_combo_edit = hwnd;
                    }
                }
            }
        }

        1
    }

    /// 控件是否可用（句柄有效 + 可见 + 启用）。
    ///
    /// 跳转后 DirectUI 子树会重建，常残留不可见的旧 Edit 与自动完成下拉框；
    /// 写进这类控件不会触发跳转，也是「第一次能跳、之后跳不动」的主因之一。
    fn is_usable(hwnd: HWND) -> bool {
        !hwnd.is_null()
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { IsWindowEnabled(hwnd) } != 0
    }

    /// 按可靠性从高到低列出文件名输入框候选（已去重并过滤不可用控件）。
    ///
    /// 仅在找不到标准输入框时尝试旧式对话框的 Edit，不能在跳转失败后改写搜索框。
    fn edit_candidates(dialog: HWND) -> Vec<HWND> {
        // 策略 1：递归扫描全树按控件 ID 定位（ID 最稳定，跳转后句柄会变但 ID 不变）。
        let mut scan = ScanCtx::default();
        unsafe {
            EnumChildWindows(dialog, Some(scan_tree), &mut scan as *mut ScanCtx as LPARAM);
        }

        // 策略 2：现代 Windows 10/11 IFileDialog 标准五层链路。
        // #32770 -> DUIViewWndClassName -> DirectUIHWND -> FloatNotifySink -> ComboBox -> Edit
        // 没有 Edit 的只读下拉（「保存类型」等）不是文件名框。
        let mut dui_edits: Vec<HWND> = Vec::new();
        unsafe {
            let dui = FindWindowExW(dialog, 0 as HWND, w!("DUIViewWndClassName"), std::ptr::null::<u16>());
            if !dui.is_null() {
                let direct_ui = FindWindowExW(dui, 0 as HWND, w!("DirectUIHWND"), std::ptr::null::<u16>());
                if !direct_ui.is_null() {
                    let mut sink = FindWindowExW(
                        direct_ui,
                        0 as HWND,
                        w!("FloatNotifySink"),
                        std::ptr::null::<u16>(),
                    );
                    while !sink.is_null() {
                        let combo =
                            FindWindowExW(sink, 0 as HWND, w!("ComboBox"), std::ptr::null::<u16>());
                        if !combo.is_null() {
                            let edit = FindWindowExW(combo, 0 as HWND, w!("Edit"), std::ptr::null::<u16>());
                            if !edit.is_null() {
                                dui_edits.push(edit);
                            }
                        }
                        sink = FindWindowExW(
                            direct_ui,
                            sink,
                            w!("FloatNotifySink"),
                            std::ptr::null::<u16>(),
                        );
                    }
                }
            }
        }

        let mut out: Vec<HWND> = Vec::new();
        for cand in [scan.id_edit, scan.id_combo_edit].into_iter().chain(dui_edits) {
            if is_usable(cand) && !out.contains(&cand) {
                out.push(cand);
            }
        }
        if out.is_empty() {
            if let Some(edit) = [scan.combo_edit, scan.any_edit].into_iter().find(|&h| is_usable(h)) {
                out.push(edit);
            }
        }
        out
    }

    /// 对话框标题可由应用自定义。只认系统的输入框标签或明确的选目录按钮；
    /// 认不出来时仍按打开 / 另存为处理，避免丢失用户输入的文件名。
    fn is_folder_picker(dialog: HWND) -> bool {
        let caption = |id, class: &str| {
            let item = unsafe { GetDlgItem(dialog, id) };
            if item.is_null()
                || unsafe { IsWindowVisible(item) } == 0
                || get_class_name(item) != class
            {
                return String::new();
            }
            get_window_text(item)
        };
        folder_captions(&caption(0x0442, "Static"), &caption(IDOK, "Button"))
    }

    fn folder_captions(label: &str, button: &str) -> bool {
        // 去掉中英文快捷键标记，如「文件夹(&F):」和「Select &Folder」。
        fn normalize(text: &str) -> String {
            let text = text.trim().trim_end_matches([':', '：']).trim_end();
            let text = match text.rsplit_once("(&") {
                Some((name, key)) if key.len() == 2 && key.ends_with(')') => name.trim_end(),
                _ => text,
            };
            text.replace('&', "").to_ascii_lowercase()
        }
        // “打开”也常用来确认文件夹；明确的文件名标签或保存按钮才排除目录框。
        match (normalize(label).as_str(), normalize(button).as_str()) {
            ("文件名" | "file name", _) | (_, "保存" | "另存为" | "save" | "save as") => false,
            ("文件夹" | "folder", _) | (_, "选择文件夹" | "select folder" | "choose folder") => true,
            _ => false,
        }
    }

    pub fn probe_file_dialog(hwnd: HWND) -> bool {
        if hwnd.is_null() || get_class_name(hwnd) != "#32770" {
            return false;
        }

        // 0. 必须是真实可见的窗口。登录瞬间系统/启动项会创建大量隐藏或最小化的
        //    #32770 窗口，它们偶尔也会有 Shell 控件子窗口，误判一次就是
        //    「明明没有另存为框，吸附条闪了一下」。
        unsafe {
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return false;
            }
        }

        // 1. 权威指纹：Shell 文件夹视图 (SHELLDLL_DefView 或 DirectUI)。
        // 只有真正的文件打开/保存框才会有这俩控件；属性页、DiskGenius SMART 绝对没有。
        let has_shell = unsafe {
            let sv = FindWindowExW(hwnd, 0 as HWND, w!("SHELLDLL_DefView"), std::ptr::null::<u16>());
            let dv = FindWindowExW(hwnd, 0 as HWND, w!("DUIViewWndClassName"), std::ptr::null::<u16>());
            !sv.is_null() || !dv.is_null()
        };

        // 2. 兼容指纹：极老式的通用对话框（没有 Shell 视图，但有经典的地址栏 ToolbarWindow32）。
        // 地址栏是属性页极少会拥有的控件。
        let has_toolbar = unsafe {
            let tb = FindWindowExW(hwnd, 0 as HWND, w!("ToolbarWindow32"), std::ptr::null::<u16>());
            !tb.is_null()
        };

        if !has_shell && !has_toolbar {
            return false;
        }

        // 3. 真正的文件对话框一定有「文件名」编辑框。
        // 用纯句柄查找判定（不跨进程读文本，不会卡住轮询）：
        // 「带地址栏 ToolbarWindow32 的 #32770」在老式程序里很常见，单靠指纹仍会误判，
        // 文件名框是它们没有的。
        if !has_filename_edit(hwnd) {
            logv!(
                "[rove:dialog_jump] probe: {:#x} has shell/toolbar but no filename edit -> not a file dialog",
                hwnd as usize
            );
            return false;
        }
        true
    }

    /// 是否存在文件名编辑框（纯结构判定，不发送任何窗口消息）。
    ///
    /// 顺序：控件 ID 0x0480 / 0x047C → Vista+ IFileDialog 的 FloatNotifySink→ComboBox→Edit
    /// → 经典直接子 Edit。
    fn has_filename_edit(dialog: HWND) -> bool {
        unsafe {
            if !GetDlgItem(dialog, 0x0480).is_null() || !GetDlgItem(dialog, 0x047C).is_null() {
                return true;
            }
            let dui =
                FindWindowExW(dialog, 0 as HWND, w!("DUIViewWndClassName"), std::ptr::null::<u16>());
            if !dui.is_null() {
                let direct =
                    FindWindowExW(dui, 0 as HWND, w!("DirectUIHWND"), std::ptr::null::<u16>());
                if !direct.is_null() {
                    let mut sink =
                        FindWindowExW(direct, 0 as HWND, w!("FloatNotifySink"), std::ptr::null::<u16>());
                    while !sink.is_null() {
                        let combo =
                            FindWindowExW(sink, 0 as HWND, w!("ComboBox"), std::ptr::null::<u16>());
                        if !combo.is_null()
                            && !FindWindowExW(combo, 0 as HWND, w!("Edit"), std::ptr::null::<u16>())
                                .is_null()
                        {
                            return true;
                        }
                        sink = FindWindowExW(
                            direct,
                            sink,
                            w!("FloatNotifySink"),
                            std::ptr::null::<u16>(),
                        );
                    }
                }
            }
            !FindWindowExW(dialog, 0 as HWND, w!("Edit"), std::ptr::null::<u16>()).is_null()
        }
    }

    #[derive(Default)]
    struct DialogAddress {
        absolute: Option<PathBuf>,
        leaf: Option<String>,
    }

    /// 只读地址栏，不用上次跳转记录推断本次是否到达。
    fn read_address(dialog: HWND) -> Option<DialogAddress> {
        // 派工到真正执行之间目标可能已经销毁。空 HWND 不能交给 EnumChildWindows。
        if dialog.is_null() || unsafe { IsWindow(dialog) } == 0 {
            return None;
        }
        unsafe extern "system" fn enum_child(hwnd: HWND, lparam: LPARAM) -> i32 {
            let ctx = &mut *(lparam as *mut DialogAddress);
            let class = get_class_name(hwnd);

            if class == "ToolbarWindow32" {
                let text = get_window_text(hwnd);
                for prefix in ["地址:", "地址：", "Address:"] {
                    if let Some(rest) = text.strip_prefix(prefix) {
                        let trimmed = rest.trim();
                        if trimmed.is_empty() {
                            break;
                        }
                        let p = PathBuf::from(trimmed);
                        if p.is_absolute() {
                            ctx.absolute = Some(p);
                            return 0;
                        }
                        // 面包屑（"此电脑 > 文档"）或纯叶子名：只留最后一段。
                        let leaf = trimmed
                            .rsplit(" > ")
                            .next()
                            .unwrap_or(trimmed)
                            .trim()
                            .to_string();
                        if !leaf.is_empty() {
                            ctx.leaf = Some(leaf);
                        }
                        break;
                    }
                }
            }
            1
        }

        let mut ctx = DialogAddress::default();
        unsafe {
            EnumChildWindows(dialog, Some(enum_child), &mut ctx as *mut DialogAddress as LPARAM);
        }
        Some(ctx)
    }

    /// 虚拟位置的地址栏可能只显示「文档」这样的叶子名，不能当成相对路径使用。
    /// 搜索时优先用绝对路径，其次匹配用户目录，最后才回退到最近成功的跳转。
    pub fn extract_current_folder(dialog: HWND) -> Option<PathBuf> {
        let DialogAddress { absolute, leaf } = read_address(dialog)?;
        if let Some(p) = absolute {
            logv!("[rove:dialog_jump] root via address bar: {:?}", p);
            return Some(p);
        }
        if let Some(p) = leaf.as_deref().and_then(resolve_leaf) {
            logv!("[rove:dialog_jump] root via leaf {:?} -> {:?}", leaf, p);
            return Some(p);
        }
        if let Some(p) = last_nav_dir(dialog) {
            logv!("[rove:dialog_jump] root via last navigated dir: {:?}", p);
            return Some(p);
        }
        let key = dialog as isize;
        if ROOT_FAIL_LOGGED.swap(key, Ordering::Relaxed) != key {
            logln!(
                "[rove:dialog_jump] !! 解析不出对话框当前目录（地址栏 leaf={:?}）",
                leaf
            );
        }
        None
    }

    /// 只有叶子名时的兜底：优先在用户目录里找同名文件夹。
    ///
    /// 刻意不遍历各盘符根目录：映射的网络驱动器 `is_dir()` 会卡 SMB。
    fn resolve_leaf(leaf: &str) -> Option<PathBuf> {
        let clean = leaf.trim_matches(|c: char| c == '\\' || c == '/');
        if clean.is_empty() || clean.contains(':') || clean.contains('>') {
            return None;
        }
        // 每次按键刷新都会走这里，逐个比对显示名要调外壳，结果要缓存。
        if let Ok(cache) = leaf_cache().lock() {
            if let Some(hit) = cache.get(clean) {
                return hit.clone();
            }
        }
        // 每次搜索都可能在新线程上，用完已知目录和外壳显示名就释放 COM。
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let got = resolve_leaf_uncached(clean);
        if initialized {
            unsafe { CoUninitialize() };
        }
        if let Ok(mut cache) = leaf_cache().lock() {
            if cache.len() >= 64 {
                cache.clear();
            }
            cache.insert(clean.to_string(), got.clone());
        }
        got
    }

    fn resolve_leaf_uncached(clean: &str) -> Option<PathBuf> {
        let profile = std::env::var("USERPROFILE").ok()?;
        let profile = Path::new(&profile);
        // 漫游配置文件可能把 USERPROFILE 指到网络上，别让它拖慢每次查询。
        if crate::fs::dir::is_remote_path(profile) {
            return None;
        }
        let direct = profile.join(clean);
        if direct.is_dir() {
            return Some(direct);
        }
        // 「文档」「桌面」「下载」这类是**本地化显示名**，真实目录叫 Documents /
        // Desktop / Downloads，直接拼路径必然找不到。先查已知文件夹（能跟着
        // OneDrive 重定向走），再扫用户目录一层，都用外壳显示名比对。
        for dir in known_dirs() {
            if matches_leaf(&dir, clean, true) {
                return Some(dir);
            }
        }
        for dir in profile_children(profile) {
            if matches_leaf(&dir, clean, false) {
                return Some(dir);
            }
        }
        None
    }

    fn leaf_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>> {
        static CACHE: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<String, Option<PathBuf>>>,
        > = std::sync::OnceLock::new();
        CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// 中文系统里外壳给出的名字（`Documents` → 「文档」）。
    ///
    /// 为什么硬编码而不全靠外壳 API：这台机器上 `SHLoadIndirectString` /
    /// `IShellItem::GetDisplayName` / `SHGetKnownFolderItem` 全都回英文
    /// `Documents`，而文件对话框地址栏显示的偏偏是「文档」—— 对话框用的
    /// 是它自己的命名资源。既然对不上，就用一张小表兜住实际会遇到的名字。
    const ALIASES: &[(&str, &[&str])] = &[
        ("Documents", &["文档", "我的文档"]),
        ("Desktop", &["桌面"]),
        ("Downloads", &["下载"]),
        ("Pictures", &["图片", "我的图片"]),
        ("Music", &["音乐", "我的音乐"]),
        ("Videos", &["视频", "我的视频"]),
        ("Favorites", &["收藏夹"]),
    ];

    /// 目录名（或它的外壳显示名 / 本地化名 / 中文别名）是否等于 `leaf`。
    ///
    /// `shell_names` 决定要不要额外问外壳两个显示名：那两次是 COM 调用，只在
    /// 已知文件夹（最多 7 个）上做；用户目录下的几十个子目录只比名字，否则
    /// 第一次遇到认不出的面包屑就会多花几十毫秒。
    fn matches_leaf(dir: &Path, leaf: &str, shell_names: bool) -> bool {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case(leaf) {
                return true;
            }
            if let Some((_, alts)) = ALIASES
                .iter()
                .find(|(real, _)| real.eq_ignore_ascii_case(name))
            {
                if alts.contains(&leaf) {
                    return true;
                }
            }
        }
        if !shell_names {
            return false;
        }
        // 网络路径上取显示名可能卡在 SMB 上。
        if crate::fs::dir::is_remote_path(dir) {
            return false;
        }
        display_name(dir).as_deref() == Some(leaf) || localized_name(dir).as_deref() == Some(leaf)
    }

    /// 外壳显示名（中文系统里 `Documents` → 「文档」）。
    ///
    /// 不用 `SHGetFileInfoW(SHGFI_DISPLAYNAME)`：对目录它常返回空串。走
    /// `IShellItem::GetDisplayName(NORMALDISPLAY)` 才拿得到本地化名字。
    fn display_name(dir: &Path) -> Option<String> {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
        unsafe {
            let wide: Vec<u16> = dir
                .as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain([0])
                .collect();
            let item: IShellItem =
                SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
            let name: PWSTR = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
            let len = (0..).take_while(|&i| *name.0.add(i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(name.0, len));
            CoTaskMemFree(Some(name.0 as *const _));
            Some(text)
        }
    }

    /// 文件夹的**本地化**名字（`desktop.ini` 的 `LocalizedResourceName`），
    /// 也就是文件对话框地址栏/面包屑里显示的那一串（`Documents` → 「文档」）。
    ///
    /// 这是唯一跟对话框所见一致的名字来源：`IShellItem` 的 NORMALDISPLAY 在
    /// 英文文件名的情况下还是回英文。
    fn localized_name(dir: &Path) -> Option<String> {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::{SHGetLocalizedName, SHLoadIndirectString};
        let wide: Vec<u16> = dir
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        let mut module = [0u16; 1024];
        let mut resid = 0i32;
        unsafe {
            SHGetLocalizedName(PCWSTR(wide.as_ptr()), &mut module, &mut resid).ok()?;
            let mlen = module.iter().position(|&c| c == 0).unwrap_or(0);
            if mlen == 0 {
                return None;
            }
            // `@模块,-资源号` 是间接字符串的写法：少了 `@` 会把原文原样吐回来。
            let mut indirect: Vec<u16> = "@".encode_utf16().collect();
            indirect.extend(String::from_utf16_lossy(&module[..mlen]).encode_utf16());
            indirect.extend(format!(",-{resid}").encode_utf16());
            indirect.push(0);
            let mut out = [0u16; 256];
            SHLoadIndirectString(PCWSTR(indirect.as_ptr()), &mut out, None).ok()?;
            let len = out.iter().position(|&c| c == 0).unwrap_or(0);
            if len == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&out[..len]))
        }
    }

    /// 已知文件夹的真实路径（跟随用户的重定向设置）。
    fn known_dirs() -> Vec<PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Favorites,
            FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, SHGetKnownFolderPath,
        };
        const IDS: [&windows::core::GUID; 7] = [
            &FOLDERID_Documents,
            &FOLDERID_Desktop,
            &FOLDERID_Downloads,
            &FOLDERID_Pictures,
            &FOLDERID_Music,
            &FOLDERID_Videos,
            &FOLDERID_Favorites,
        ];
        let mut out = Vec::with_capacity(IDS.len());
        for id in IDS {
            unsafe {
                let wide = match SHGetKnownFolderPath(id, Default::default(), None) {
                    Ok(w) => w,
                    Err(_) => continue,
                };
                let len = (0..).take_while(|&i| *wide.0.add(i) != 0).count();
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(wide.0, len));
                CoTaskMemFree(Some(wide.0 as *const _));
                out.push(PathBuf::from(text));
            }
        }
        out
    }

    /// 用户目录下的一层子目录（名字是英文，显示名可能是中文）。
    fn profile_children(profile: &Path) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(profile) else {
            return Vec::new();
        };
        rd.flatten()
            .map(|e| e.path())
            .filter(|p| !crate::fs::dir::is_remote_path(p) && p.is_dir())
            .take(64)
            .collect()
    }

    /// 最近一次由本程序驱动跳转的目录（同一个对话框、同一进程，10 分钟内有效）。
    fn last_nav_dir(dialog: HWND) -> Option<PathBuf> {
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(dialog, &mut pid);
        }
        let guard = LAST_NAV.lock().ok()?;
        let (hwnd, nav_pid, path, at) = guard.as_ref()?;
        if *hwnd != dialog as isize || *nav_pid != pid {
            return None;
        }
        if at.elapsed() > std::time::Duration::from_secs(600) {
            return None;
        }
        // 这条链路跑在界面线程上，远程路径的 is_dir() 会在挂掉的共享上卡几秒。
        // 目录是我们自己刚跳成功的，直接信它。
        if crate::fs::dir::is_remote_path(path) || path.is_dir() {
            Some(path.clone())
        } else {
            None
        }
    }

    /// 触发对话框接受。
    fn trigger_accept(dialog: HWND) -> bool {
        unsafe {
            // 直接向对话框发送 IDOK 命令，不再依赖按钮句柄（跨线程句柄极易失效）
            PostMessageW(
                dialog,
                WM_COMMAND,
                (BN_CLICKED << 16 | IDOK as u32) as usize,
                0,
            ) != 0
        }
    }

    /// DirectUI 可能在切换目录时重建输入框，旧句柄不可再用。
    fn read_edit(dialog: HWND, preferred: HWND) -> Option<(HWND, String)> {
        let edit = if is_usable(preferred) && unsafe { IsChild(dialog, preferred) } != 0 {
            preferred
        } else {
            edit_candidates(dialog).into_iter().next()?
        };
        Some((edit, try_window_text(edit)?))
    }

    fn restore_filename(edit: HWND, name: &str) {
        if set_window_text(edit, name) && !name.is_empty() {
            send_sync(edit, EM_SETSEL, 0, -1, 100);
        }
    }

    // 文件框有时重置为空，有时回到应用提供的默认名。记下首次重置值，
    // 目录加载完成后若内容又变了，说明用户已经选择文件或输入新名字。
    fn wait_for_reset(dialog: HWND, edit: HWND, target: &str) -> Option<String> {
        let start = Instant::now();
        let settle = Duration::from_millis(400);
        loop {
            if let Some((_, text)) = read_edit(dialog, edit) {
                if text.trim_end_matches('\\') != target.trim_end_matches('\\') {
                    std::thread::sleep(settle.saturating_sub(start.elapsed()));
                    return Some(text);
                }
            }
            if start.elapsed() >= settle || !is_usable(dialog) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn should_restore(folder_picker: bool, original: &str, reset: &str, now: &str) -> bool {
        !folder_picker && !original.is_empty() && original != reset && now == reset
    }

    fn drive_dialog(dialog: HWND, target: &str, guard: &NavGuard) -> bool {
        unsafe { SetForegroundWindow(dialog) };
        std::thread::sleep(Duration::from_millis(50));
        let folder_picker = is_folder_picker(dialog);
        for edit in edit_candidates(dialog).into_iter().take(3) {
            if !guard.current() || !is_usable(dialog) {
                return false;
            }
            let Some(original) = try_window_text(edit) else {
                continue;
            };
            let reset = if set_window_text(edit, target) && trigger_accept(dialog) {
                wait_for_reset(dialog, edit, target)
            } else {
                None
            };
            // 仅靠输入变化会把「确认被忽略后用户自己改名」误判为跳转成功。
            // 地址栏能给出绝对路径时以它为准，虚拟位置仍需依赖输入框的重置。
            let address = read_address(dialog).and_then(|a| a.absolute);
            if !guard.current() || !is_usable(dialog) {
                return false;
            }
            let Some((current, now)) = read_edit(dialog, edit) else {
                return false;
            };
            if now.trim_end_matches('\\') == target.trim_end_matches('\\') {
                // 确认失败：只撤销本次写入，原来为空也不能留下临时路径。
                restore_filename(current, &original);
                continue;
            }
            let Some(reset) = reset else { continue };
            if address.is_some_and(|p| !crate::fs::dir::same_path_loose(&p, Path::new(target))) {
                return false;
            }
            if should_restore(folder_picker, &original, &reset, &now) {
                restore_filename(current, &original);
            }
            return true;
        }
        false
    }

    /// 只在界面线程预留跳转。检查目录（尤其是失联的网络共享）及写历史均在后台。
    pub fn navigate_dialog(dialog: HWND, target_dir: &Path) -> Result<(), String> {
        let guard = NavGuard::acquire().ok_or("已有跳转进行中")?;
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(dialog, &mut pid) };
        let hwnd = dialog as isize;
        let path = target_dir.to_path_buf();
        std::thread::spawn(move || {
            use std::io::ErrorKind::{NotADirectory, NotFound};

            let metadata = path.metadata();
            if !guard.current() {
                return;
            }
            match metadata {
                Ok(meta) if meta.is_dir() => {}
                Err(e) if !matches!(e.kind(), NotFound | NotADirectory) => {
                    logv!("[rove:dialog_jump] 目标目录暂不可用：{}", e);
                    return;
                }
                _ => {
                    if !crate::fs::dir::is_remote_path(&path) {
                        crate::search::jump::forget(&path);
                    }
                    return;
                }
            }
            let dialog = hwnd as HWND;
            let mut current_pid = 0;
            unsafe { GetWindowThreadProcessId(dialog, &mut current_pid) };
            if pid == 0 || current_pid != pid || !target_still_valid(dialog) {
                return;
            }
            // 尾斜杠让系统把它当作目录，而不是待保存的文件名。
            let mut target = path.to_string_lossy().into_owned();
            if !target.ends_with('\\') {
                target.push('\\');
            }
            if !drive_dialog(dialog, &target, &guard) {
                logln!("!! [rove:dialog_jump] 跳转未生效");
                return;
            }
            if let Ok(mut last) = LAST_NAV.lock() {
                *last = Some((hwnd, pid, path.clone(), Instant::now()));
            }
            drop(guard);
            crate::search::jump::record_history(&path);
        });
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn folder_picker_uses_controls_not_the_application_title() {
            assert!(folder_captions("文件夹(&F)：", "打开(&O)"));
            assert!(folder_captions("&Folder:", "Use"));
            assert!(folder_captions("", "Select &Folder"));
            assert!(!folder_captions("File &name:", "Choose folder"));
            assert!(!folder_captions("文件夹:", "保存(&S)"));
            assert!(!folder_captions("", "Open"));
            assert!(!folder_captions("", ""));
        }

        #[test]
        fn restore_only_an_unchanged_file_dialog_reset() {
            assert!(should_restore(false, "typed", "", ""));
            assert!(should_restore(false, "typed", "default", "default"));
            assert!(!should_restore(false, "typed", "default", "new"));
            assert!(!should_restore(false, "typed", "default", ""));
            assert!(!should_restore(true, "before", "after", "after"));
            assert!(!should_restore(true, "before", "after", "child"));
        }
    }

    /// 获取对话框的精确可视边界，并判定吸附位置（bottom 或 top）。
    fn get_dialog_placement(hwnd: HWND) -> (i32, i32, i32, &'static str) {
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        let res = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                &mut rect as *mut _ as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
        };
        if res != 0 {
            unsafe {
                GetWindowRect(hwnd, &mut rect);
            }
        }

        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let w = rect.right - rect.left;

        // 预估下拉列表最大高度 350px：若下方放不下且上方空间充足，则吸附到对话框顶部。
        if rect.bottom + 350 > screen_h && rect.top > 350 {
            (rect.left, rect.top, w, "top")
        } else {
            (rect.left, rect.bottom, w, "bottom")
        }
    }

    /// 定时轮询前台窗口（由主线程 Slint 定时器驱动，见 app.rs 的 jump_poll_timer）。
    ///
    /// 必须在主线程调用：此前挂在钩子线程的 `SetTimer` 会因 WINEVENT_OUTOFCONTEXT
    /// 钩子持续投递 LOCATIONCHANGE 事件导致队列长期非空，WM_TIMER 作为低优先级消息被饿死。
    ///
    /// 解决的是「对话框刚打开时子控件（SHELLDLL_DefView / DirectUI）尚未创建，
    /// 该次 FOREGROUND 探测失败且之后不再触发」导致吸附条迟迟不出现的问题。
    /// 吸附目标是否已经不在了（被关掉 / 被隐藏）。
    ///
    /// 纯句柄判定，不发消息、不读文本，可以在 500ms 轮询里随意调；
    /// 没有吸附目标时返回 false（无事可做）。
    fn target_gone() -> bool {
        let cur = CURRENT_DIALOG.load(Ordering::SeqCst) as HWND;
        if cur.is_null() {
            return false;
        }
        unsafe {
            if IsWindow(cur) == 0 || IsWindowVisible(cur) == 0 {
                return true;
            }
            // 有些对话框「关掉」其实是搵到屏幕外藏起来（-32000 坐标）或缩成 0 尺寸，
            // WS_VISIBLE 还在；只看可见标志会漏判（改文件夹图标的图标选择框就是怀疑对象）。
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(cur, &mut r) != 0
                && (r.right - r.left <= 0
                    || r.bottom - r.top <= 0
                    || r.left <= -10000
                    || r.top <= -10000)
            {
                return true;
            }
        }
        false
    }

    /// 目标已关掉 / 已隐藏：立即收起吸附条。
    ///
    /// 必须在「前台换成一个我们要忽略的窗口」那条早退分支**之前**调：
    /// 改文件夹图标时，图标选择框关掉后前台会落到属性页（`#32770` +
    /// “xxx Properties” 标题）——那正是 `is_system_ui_window` 要忽略的窗口，
    /// 旧代码在这里直接 return，吸附条就永远留在了屏幕上。
    /// 另存为框关掉后前台是资源管理器（不在忽略列表），所以看起来没这个问题。
    fn drop_gone_target(why: &str) {
        if !target_gone() {
            return;
        }
        let prev = CURRENT_DIALOG.swap(0, Ordering::SeqCst);
        if prev != 0 {
            logln!(
                "[rove:dialog_jump] detach({why}): target {:#x} gone -> hiding",
                prev as usize
            );
            let _ = slint::invoke_from_event_loop(|| {
                crate::app::hide_dialog_jump();
            });
        }
    }

    pub fn poll_foreground() {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return;
        }
        // 先确认原来的吸附目标还活着：下面几条早退分支（自己的窗口、系统 UI、
        // 跳转中）都不应该让一条已死目标的吸附条留在屏幕上。
        drop_gone_target("poll");
        // 豁免自身窗口：用户点击吸附条后它就是前台窗口，绝不能据此判定对话框失焦
        if is_own_window(hwnd) {
            return;
        }
        if hwnd as isize == JUMP_WINDOW_HWND.load(Ordering::SeqCst) {
            return;
        }
        // 已吸附到该对话框且前台未变化：跳过重量级的控件树递归探测。
        // 移动跟随由 LOCATIONCHANGE 事件负责，失焦由 FOREGROUND 事件负责，二者均已正常工作。
        if hwnd as isize == CURRENT_DIALOG.load(Ordering::SeqCst) {
            return;
        }

        // 核心修复：跳转过程中，对话框会因为 UI 重建导致暂时探测失败，
        // 此时忽略失焦判断，避免吸附窗被误隐藏导致 jump_target 丢失。
        if is_navigating() {
            return;
        }

        // 核心修复：忽略系统 UI 窗口（如输入法切换框），防止切换输入法时误判失焦
        if is_system_ui_window(hwnd) {
            return;
        }

        if probe_file_dialog(hwnd) {
            let prev = CURRENT_DIALOG.swap(hwnd as isize, Ordering::SeqCst);
            if prev != hwnd as isize {
                let (x, y, w, placement) = get_dialog_placement(hwnd);
                // level 1：吸附条出现是用户可见事件，也是「根本不该出现」误判的现场。
                logln!(
                    "[rove:dialog_jump] attach(poll) dialog={:#x} class={:?} title={:?} rect=({},{} w={}) placement={}",
                    hwnd as usize,
                    get_class_name(hwnd),
                    get_window_text(hwnd),
                    x, y, w, placement
                );
                let hwnd_usize = hwnd as usize;
                let p = placement.to_string();
                let _ = slint::invoke_from_event_loop(move || {
                    crate::app::show_dialog_jump(hwnd_usize, x, y, w, p);
                });
            }
        } else {
            let prev = CURRENT_DIALOG.swap(0, Ordering::SeqCst);
            if prev != 0 {
                logln!(
                    "[rove:dialog_jump] detach(poll): foreground is {:#x} class={:?} -> hiding",
                    hwnd as usize,
                    get_class_name(hwnd)
                );
                let _ = slint::invoke_from_event_loop(|| {
                    crate::app::hide_dialog_jump();
                });
            }
        }
    }

    /// 当前吸附目标是否仍是那个真正的文件对话框。
    ///
    /// 用户在吸附窗里点选时先过这一关：对话框可能已经被关掉、切走或被重建
    /// （跳转后 DirectUI 会重建、旧句柄作废），继续往旧句柄写字符串只会静默失败，
    /// 表现为「点了没反应」而且永远不恢复。
    /// 当前对话框的几何 `(x, y, w, placement)`，只读窗口属性（不发跨进程消息），
    /// 可以在界面线程上调用。跳转失败后用它重新锚定吸附条。
    ///
    /// 窗口已经没了 / 拿不到有效宽度时返回 None，调用方退回缓存的那份几何 ——
    /// 否则会拿全 0 的矩形把吸附条摆到屏幕左上角。
    pub fn dialog_geom(hwnd: HWND) -> Option<(i32, i32, i32, String)> {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return None;
        }
        let (x, y, w, placement) = get_dialog_placement(hwnd);
        if w <= 0 {
            return None;
        }
        Some((x, y, w, placement.to_string()))
    }

    pub fn target_still_valid(hwnd: HWND) -> bool {
        !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 && probe_file_dialog(hwnd)
    }

    pub fn start_daemon() {
        std::thread::Builder::new()
            .name("rove-dialog-hook".into())
            .spawn(|| unsafe {
                logv!("[rove:dialog_jump] hook thread started");

                let hook = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    0 as HMODULE,
                    Some(winevent_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );

                let mut msg = std::mem::zeroed();
                while GetMessageW(&mut msg, 0 as HWND, 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                if !hook.is_null() {
                    UnhookWinEvent(hook);
                }
            })
            .expect("spawn rove-dialog-hook thread");
    }

    unsafe extern "system" fn winevent_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        _id_child: i32,
        _event_thread: u32,
        _event_time: u32,
    ) {
        if id_object != 0 || hwnd.is_null() {
            return;
        }

        // 核心修复 1：豁免自身所有窗口（吸附窗 / 主窗口）。
        // 优先用进程归属判断——它不依赖吸附窗 HWND 是否已登记成功。
        if is_own_window(hwnd) {
            return;
        }
        let jump_hwnd = JUMP_WINDOW_HWND.load(Ordering::SeqCst) as HWND;
        if hwnd == jump_hwnd {
            return;
        }

        match event {
            EVENT_SYSTEM_FOREGROUND => {
                // 前台已经换人了：先看旧目标是不是已经关掉/隐藏了（见
                // drop_gone_target 的注释：属性页会挡在早退分支里）。
                drop_gone_target("hook-foreground");
                if probe_file_dialog(hwnd) {
                    // 核心修复 2：同窗口防抖。仅当这是一个新对话框或从外部切回时才呼出并抢焦点；
                    // 若只是吸附窗与该对话框之间互点，prev == hwnd，静默保持，不抢焦点。
                    let prev = CURRENT_DIALOG.swap(hwnd as isize, Ordering::SeqCst);
                    if prev != hwnd as isize {
                        let (x, y, w, placement) = get_dialog_placement(hwnd);
                        logln!(
                            "[rove:dialog_jump] attach(hook) dialog={:#x} class={:?} title={:?} rect=({},{} w={}) placement={}",
                            hwnd as usize,
                            get_class_name(hwnd),
                            get_window_text(hwnd),
                            x, y, w, placement
                        );
                        let hwnd_usize = hwnd as usize;
                        let p = placement.to_string();
                        let _ = slint::invoke_from_event_loop(move || {
                            crate::app::show_dialog_jump(hwnd_usize, x, y, w, p);
                        });
                    } else {
                        // 同一对话框反复获得焦点：仅跟随更新位置，避免重复抢焦点。
                        let (x, y, w, placement) = get_dialog_placement(hwnd);
                        let p = placement.to_string();
                        let _ = slint::invoke_from_event_loop(move || {
                            crate::app::update_dialog_jump_position(x, y, w, p);
                        });
                    }
                } else {
                    // 核心修复：忽略系统 UI 窗口
                    if is_system_ui_window(hwnd) {
                        // 属性页（“xxx Properties”）就落在这里：它关掉后留下的吸附条
                        // 就是被这条早退藏住的。降到详细级，排查时把日志开到 2 级即可看到。
                        logv!(
                            "[rove:dialog_jump] ignore system-ui foreground {:#x} class={:?} title={:?}",
                            hwnd as usize,
                            get_class_name(hwnd),
                            get_window_text(hwnd)
                        );
                        return;
                    }

                    // 核心修复：跳转过程中不隐藏，防止 jump_target 丢失
                    if is_navigating() {
                        return;
                    }

                    let prev = CURRENT_DIALOG.swap(0, Ordering::SeqCst);
                    if prev != 0 {
                        logln!(
                            "[rove:dialog_jump] detach(hook): foreground is {:#x} class={:?} -> hiding",
                            hwnd as usize,
                            get_class_name(hwnd)
                        );
                        let _ = slint::invoke_from_event_loop(|| {
                            crate::app::hide_dialog_jump();
                        });
                    }
                }
            }
            EVENT_OBJECT_DESTROY => {
                let cur = CURRENT_DIALOG.load(Ordering::SeqCst);
                if cur == hwnd as isize {
                    CURRENT_DIALOG.store(0, Ordering::SeqCst);
                    logln!("[rove:dialog_jump] dialog {:#x} destroyed, hiding", hwnd as usize);
                    let _ = slint::invoke_from_event_loop(|| {
                        crate::app::hide_dialog_jump();
                    });
                }
            }
            EVENT_OBJECT_LOCATIONCHANGE => {
                let cur = CURRENT_DIALOG.load(Ordering::SeqCst);
                if cur == hwnd as isize {
                    let (x, y, w, placement) = get_dialog_placement(hwnd);
                    let p = placement.to_string();
                    let _ = slint::invoke_from_event_loop(move || {
                        crate::app::update_dialog_jump_position(x, y, w, p);
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn start_daemon() {}

    /// 非 Windows 没有可吸附的对话框。
    pub fn dialog_geom(_hwnd: *mut core::ffi::c_void) -> Option<(i32, i32, i32, String)> {
        None
    }

    /// 非 Windows 下没有吸附功能，永远视为无效目标。
    pub fn target_still_valid(_hwnd: *mut core::ffi::c_void) -> bool {
        false
    }

    /// 非 Windows 下没有吸附窗，登记/注销都是空操作。
    pub fn register_jump_window(_hwnd: isize) {}

    /// 非 Windows 下没有吸附目标可忘。
    pub fn forget_current_dialog() {}
}

pub use imp::*;
