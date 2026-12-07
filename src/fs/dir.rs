//! 目录枚举与排序。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::entry::FileEntry;

/// 调试日志：写入 exe 同目录的 `rove.log`（前缀 `[rove:dirsize]`）。
///
/// 用 `log_write_lvl("L2", …)`：`log_write` 固定打 `L0` 标签，会让「只在 verbose
/// 下才输出」的一行看着像常开的异常（与 `app.rs` 里同名函数保持一致）。
#[cfg(windows)]
fn dirsize_trace(msg: String) {
    if crate::app::log_enabled(2) {
        crate::app::log_write_lvl("L2", &format!("[rove:dirsize] {msg}"));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Type,
    Path,
    /// 「盘符」：「此电脑」视图的主键（该视图没有名称列）。
    Drive,
}

#[derive(Clone, Copy, Debug)]
pub struct SortState {
    pub key: SortKey,
    pub ascending: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
        }
    }
}

/// 路径的最后一段作为显示名（标签标题、窗口标题、最近访问、跳转固定项共用）。
///
/// `Path::file_name()` 对 UNC 共享根返回 `None`：`\\192.168.1.5\abc` 里
/// 「abc」属于 Prefix 组件而不是普通目录段，调用方只能退化到整条路径，
/// 标签上就出现 `\\192.168.1.5\abc` 这种长标题（而且无法在 150px 里截断得好看）。
/// 这里按 UNC 前缀补一个兜底：
///   `\\server\share`  → `share`
///   `\\server`        → `server`（服务器根，本身就是它的「名字」）
/// 其余路径行为不变（`C:\` 这类盘根仍是原来的 `C:\`）。
pub fn leaf_name(path: &Path) -> String {
    if let Some(name) = path.file_name() {
        let name = name.to_string_lossy().into_owned();
        if !name.is_empty() {
            return name;
        }
    }
    if let Some(name) = unc_leaf(path) {
        return name;
    }
    path.to_string_lossy().into_owned()
}

/// UNC 前缀里的共享名 / 服务器名（非 UNC 路径返回 `None`）。
fn unc_leaf(path: &Path) -> Option<String> {
    let mut comps = path.components();
    let std::path::Component::Prefix(prefix) = comps.next()? else { return None };
    let (server, share) = match prefix.kind() {
        std::path::Prefix::UNC(server, share)
        | std::path::Prefix::VerbatimUNC(server, share) => (server, share),
        _ => return None,
    };
    let share = share.to_string_lossy();
    let text = if share.trim_matches('\\').is_empty() {
        server.to_string_lossy().into_owned()
    } else {
        share.into_owned()
    };
    let text = text.trim_matches('\\');
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// `\\host` / `\\host\` 形式：只有服务器名，没有共享名。
/// 它不是普通文件系统路径（`GetFileAttributes` 打不开），需要枚举共享。
pub fn is_unc_server_root(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"\\") else {
        return false;
    };
    !rest.is_empty() && !rest.trim_end_matches('\\').contains('\\')
}

/// 文本形态是不是网络路径（UNC）。
///
/// 兼容正斜杠写法 `//server/share`；`\\?\C:\...` 这种 verbatim 前缀的
/// **本地**路径不算网络路径，而 `\\?\UNC\...` 仍然是。
///
/// 调用方用它来决定「要不要在界面线程上 stat」：网络盘掉线时一次 `exists()`
/// 就能把界面卡住好几秒。
pub fn is_network_path_text(text: &str) -> bool {
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_ascii_uppercase().starts_with("UNC\\");
    }
    text.starts_with(r"\\") || text.starts_with("//")
}

/// 这条路径所在的卷是不是网络卷：UNC 文本，**或映射到网络盘的盘符**。
///
/// `is_network_path_text` 只看文本，识别不出 `O:\Video` 这种映射盘；而服务器
/// 掉线时对它做一次 `is_dir()` / 列举，界面线程会卡几十秒（窗口「未响应」）。
///
/// `GetDriveTypeW` 只查本机设备表，不产生任何网络 I/O，因此在界面线程上调用
/// 是安全的 —— 这里正是用它来判断「这个 stat 到底能不能做」。
/// 是不是 Rove 自己的**虚拟根**（回收站 `recycle://`）。
///
/// 这种路径只存在于内存里：磁盘上没有它，`symlink_metadata` 会报 `NotFound`，
/// 即使用 `NotFound` 判「目录被删了」也不能用在它身上 —— 否则回收站视图会被
/// 当成「路径已不存在」一秒内踢回「此电脑」。轮询 / 信号 / 回退都要跳过它。
pub fn is_virtual_path(path: &std::path::Path) -> bool {
    path == crate::fs::drives::recycle_virtual_path()
}

pub fn is_remote_path(path: &std::path::Path) -> bool {
    if is_network_path_text(&path.to_string_lossy()) {
        return true;
    }
    #[cfg(windows)]
    {
        let root = match path.components().next() {
            Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
                std::path::Prefix::Disk(letter) | std::path::Prefix::VerbatimDisk(letter) => {
                    [letter as u16, b':' as u16, b'\\' as u16, 0]
                }
                _ => return false,
            },
            _ => return false,
        };
        // 4 = DRIVE_REMOTE：windows-sys 把这组常量放在
        // `Win32_System_WindowsProgramming` 里，为它单独开一个 feature 不划算。
        const DRIVE_REMOTE: u32 = 4;
        unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE
        }
    }
    #[cfg(not(windows))]
    false
}

/// 宽松比较两条路径是不是同一个（大小写、正/反斜杠、末尾分隔符都无所谓）。
///
/// 只用于「把外部给的路径和列举结果对上」：浏览器传来的 `%1` / `/select,"..."`
/// 大小写和磁盘上的实际名字不一定一致（`C:\\Users\\Captain\\Downloads` vs
/// `c:\\users\\captain\\downloads\\file.zip`），而 `PathBuf` 的 `==` 在
/// Windows 上也是逐字节比较，会漏配。真正的判定仍交给文件系统。
pub fn same_path_loose(a: &std::path::Path, b: &std::path::Path) -> bool {
    fn norm(path: &std::path::Path) -> String {
        let text = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        // 盘符根 / UNC 共享根不能剥掉分隔符（`D:\` 与 `D:` 含义不同）。
        let trimmed = text.trim_end_matches('\\');
        if trimmed.is_empty() || (trimmed.len() <= 2 && trimmed.ends_with(':')) {
            text
        } else {
            trimmed.to_string()
        }
    }
    norm(a) == norm(b)
}

/// `child` 是不是在 `parent` 里面（含多层；本身不算）。
///
/// 与 [`same_path_loose`] 同一套归一化：大小写、正反斜杠、末尾分隔符都不计较。
/// 暂存盘靠它判断「父目录已经暂存过了，子项不用再加一遍」。
pub fn is_descendant_loose(parent: &std::path::Path, child: &std::path::Path) -> bool {
    fn norm(path: &std::path::Path) -> String {
        let text = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let trimmed = text.trim_end_matches('\\');
        if trimmed.is_empty() || (trimmed.len() <= 2 && trimmed.ends_with(':')) {
            text
        } else {
            trimmed.to_string()
        }
    }
    let p = norm(parent);
    let c = norm(child);
    if c.len() <= p.len() || !c.starts_with(&p) {
        return false;
    }
    // 必须落在分隔符后面：`C:\ab` 不能吃掉 `C:\abc`。
    p.ends_with('\\') || c.as_bytes().get(p.len()) == Some(&b'\\')
}

/// 枚举服务器上的共享目录（等价于资源管理器打开 `\\host` 看到的东西）。
#[cfg(windows)]
fn list_unc_shares(host: &str) -> Vec<FileEntry> {
    use windows::core::PWSTR;
    use windows::Win32::Storage::FileSystem::{
        NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK, STYPE_SPECIAL,
    };
    use windows::Win32::NetworkManagement::NetManagement::NetApiBufferFree;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn pwstr_to_string(text: PWSTR) -> String {
        if text.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        unsafe {
            while *text.0.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(text.0, len))
        }
    }

    let server = wide(host);
    let mut buffer: *mut u8 = std::ptr::null_mut();
    let mut read: u32 = 0;
    let mut total: u32 = 0;
    let mut resume: u32 = 0;
    let status = unsafe {
        NetShareEnum(
            windows::core::PCWSTR(server.as_ptr()),
            1,
            &mut buffer,
            u32::MAX,
            &mut read,
            &mut total,
            Some(&mut resume),
        )
    };
    // 0 = NERR_Success；234 = ERROR_MORE_DATA（还有下一页，先拿这一页）。
    if status != 0 && status != 234 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    if !buffer.is_null() {
        let items = unsafe {
            std::slice::from_raw_parts(buffer as *const SHARE_INFO_1, read as usize)
        };
        for item in items {
            let name = pwstr_to_string(item.shi1_netname);
            if name.is_empty() {
                continue;
            }
            let kind = item.shi1_type.0;
            // 只要磁盘目录，且不列管理共享（C$ / ADMIN$ / IPC$ 这类，资源管理器也不显示）。
            if kind & STYPE_MASK.0 != STYPE_DISKTREE.0 {
                continue;
            }
            if kind & STYPE_SPECIAL.0 != 0 || name.ends_with('$') {
                continue;
            }
            let path = Path::new(host).join(&name);
            entries.push(FileEntry::from_path(&path, true, 0, None, false));
        }
        unsafe {
            let _ = NetApiBufferFree(Some(buffer as *const core::ffi::c_void));
        }
    }
    entries
}

#[cfg(not(windows))]
fn list_unc_shares(_host: &str) -> Vec<FileEntry> {
    Vec::new()
}

/// 枚举目录内容（不递归）。此函数运行在工作线程，可以放心阻塞。
///
/// 返回 `Err` 表示「读不出来」（权限 / 路径已删 / 共享掉线），与「目录是空的」
/// 严格区分：这个区别在界面上很要紧，一次网络抖动读失败以前也返回空表，
/// 标签就永久显示「此文件夹为空」，用户以为目录被清空了。
pub fn try_list_directory(path: &Path) -> Result<Vec<FileEntry>, std::io::Error> {
    // 服务器根不是文件系统路径：用共享枚举代替 read_dir。
    if is_unc_server_root(path) {
        let host = path.to_string_lossy().trim_end_matches('\\').to_string();
        return Ok(list_unc_shares(&host));
    }
    let read_dir = std::fs::read_dir(path)?;
    let mut entries = Vec::new();
    let is_network = path.to_string_lossy().starts_with(r"\\");

    for entry in read_dir.flatten() {
        let path = entry.path();
        // 只有非 Windows 才用 '.' 前缀判隐藏，别的平台照旧保留文件名。
        #[cfg(not(windows))]
        let name = entry.file_name().to_string_lossy().into_owned();

        // 核心修复：网络路径下直接使用 entry.metadata()，避免二次跨网络请求；
        // 本地路径仍用 symlink_metadata 防止 Junction 死循环。
        let meta = if is_network {
            entry.metadata().ok()
        } else {
            std::fs::symlink_metadata(&path).ok()
        };

        let Some(meta) = meta else { continue; };

        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta.modified().ok();

        // 隐藏与否只看**文件系统自己的属性**：Windows 上就是
        // FILE_ATTRIBUTE_HIDDEN（= 2），与资源管理器一致。
        //
        // 以前还额外把「以 '.' 开头」当成隐藏 —— 那是 Unix 的约定，在 Windows
        // 上 `.git` / `.vscode` / `.env` 只是普通名字，一律藏起来会让用户找不到
        // 自己的东西。
        #[cfg(windows)]
        let is_hidden = {
            use std::os::windows::fs::MetadataExt;
            (meta.file_attributes() & 2) != 0
        };
        #[cfg(not(windows))]
        let is_hidden = name.starts_with('.');

        entries.push(FileEntry::from_path(&path, is_dir, size, modified, is_hidden));
    }
    Ok(entries)
}

/// 排序：目录恒在前，其后按当前键比较。
pub fn sort_entries(entries: &mut [FileEntry], sort: SortState) {
    entries.sort_by(|a, b| entry_cmp(a, b, sort));
}

/// 单对条目的比较规则（与 [`sort_entries`] 完全同源）。
///
/// 单独暴露出来是给「条目 + 与条目逐项平行的辅助数据」一起排序用的：
/// 拼音缓存不能只排条目、留着自己不动（会错位），必须用同一套比较规则。
pub fn entry_cmp(a: &FileEntry, b: &FileEntry, sort: SortState) -> std::cmp::Ordering {
    // 目录优先。
    match (a.is_dir, b.is_dir) {
        (true, false) => return std::cmp::Ordering::Less,
        (false, true) => return std::cmp::Ordering::Greater,
        _ => {}
    }

    let ord = match sort.key {
        SortKey::Name => natural_cmp(&a.name, &b.name),
        SortKey::Size => {
            // 核心修复 1：未知大小视为沉底（不论升序降序都在最后）
            let a_known = a.dir_size_loaded;
            let b_known = b.dir_size_loaded;
            if a_known != b_known {
                // 已知的排在前，未知的排在后
                return b_known.cmp(&a_known);
            } else {
                a.size.cmp(&b.size)
            }
        }
        SortKey::Modified => a.modified.cmp(&b.modified),
        SortKey::Type => a.type_text.cmp(&b.type_text),
        // 路径：回收站条目的 `path` 是 Shell 内部 id（排序毫无意义），
        // 有「删除前原始路径」时按它排；普通目录两者相同。
        SortKey::Path => match (&a.original_path, &b.original_path) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.path.cmp(&b.path),
        },
        // 盘符：驱动器路径形如 `C:\`，按路径字典序即 C、D、E…
        SortKey::Drive => a.path.cmp(&b.path),
    };

    if ord == std::cmp::Ordering::Equal && sort.key != SortKey::Name {
        // 核心修复 2：非名称排序时，如果大小或时间相等（包括都是未知），用名称兜底，保证稳定不乱
        return natural_cmp(&a.name, &b.name);
    }

    if sort.ascending { ord } else { ord.reverse() }
}

/// 自然序比较：数字段按数值比较（"file2" < "file10"），大小写不敏感。
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ac), Some(bc)) => {
                if ac.is_ascii_digit() && bc.is_ascii_digit() {
                    let mut an = String::new();
                    let mut bn = String::new();
                    while let Some(c) = ai.peek().copied() {
                        if c.is_ascii_digit() {
                            an.push(c);
                            ai.next();
                        } else {
                            break;
                        }
                    }
                    while let Some(c) = bi.peek().copied() {
                        if c.is_ascii_digit() {
                            bn.push(c);
                            bi.next();
                        } else {
                            break;
                        }
                    }
                    let av: u128 = an.parse().unwrap_or(0);
                    let bv: u128 = bn.parse().unwrap_or(0);
                    match av.cmp(&bv) {
                        std::cmp::Ordering::Equal => continue,
                        other => return other,
                    }
                }
                let al = ac.to_lowercase().next().unwrap_or(ac);
                let bl = bc.to_lowercase().next().unwrap_or(bc);
                match al.cmp(&bl) {
                    std::cmp::Ordering::Equal => {
                        ai.next();
                        bi.next();
                    }
                    other => return other,
                }
            }
        }
    }
}

/// 按文件名过滤（大小写不敏感的子串匹配）。当前由 PaneState::rebuild_display
/// 内联实现，保留作单元测试与复用入口。
#[cfg(test)]
pub fn filter_entries(entries: &[FileEntry], filter: &str) -> Vec<usize> {
    if filter.trim().is_empty() {
        return (0..entries.len()).collect();
    }
    let needle = filter.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.name.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect()
}

/// 测试辅助：构造一个条目。
#[cfg(test)]
pub fn test_entry(name: &str, is_dir: bool, size: u64) -> FileEntry {
    FileEntry {
        name: name.to_string(),
        path: Path::new(name).to_path_buf(),
        original_path: None,
        is_dir,
        size,
        modified: None,
        ext: String::new(),
        style: super::entry::IconStyle::Generic,
        type_text: String::new(),
        extra: String::new(),
        is_hidden: false,
        dir_size_loaded: true,
        dir_size_partial: false,
        dir_size_deferred: false,
    }
}

/// Windows 云按需文件/占位目录属性（OneDrive / iCloud / Dropbox 等）。
///
/// 0x00040000: FILE_ATTRIBUTE_RECALL_ON_OPEN
/// 0x00400000: FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
#[cfg(windows)]
const FILE_ATTRIBUTE_RECALL: u32 = 0x00040000 | 0x00400000;

/// 计算文件夹总大小（跳过 symlink/Junction 重解析点/云占位，支持外部中断）。
/// 返回 (总字节数, 是否为不完全统计下界)。
///
/// 走 [`dir_size_bulk`]：一次系统调用取回一整页目录项。拿不到（非 Windows、
/// 卷不支持这个信息类）才退回 [`calculate_dir_size_walk`] 的逐条递归。
pub fn calculate_dir_size(dir: &Path, stop: &AtomicBool) -> (u64, bool) {
    #[cfg(windows)]
    {
        if let Some(res) = dir_size_bulk(dir, stop) {
            return res;
        }
    }
    calculate_dir_size_walk(dir, stop)
}

/// 一次 `GetFileInformationByHandleEx` 取回一整批目录项的目录遍历。
///
/// 旧实现每个条目两次系统调用（`read_dir` 枚举 + `symlink_metadata`），几块
/// 24 TB 的机械盘上磁头要响好几分钟；这里每 64 KiB 缓冲才发一次调用，名字、
/// 属性、大小都在同一条记录里，不再逐条 stat。做法与 Pulse 的
/// `folder_size_scanner.cpp` 一致（`FileFullDirectoryInfo` + 一次性缓冲）。
///
/// 返回 `None` = 这套接口在这个路径上用不了，调用方退回递归版。
#[cfg(windows)]
fn dir_size_bulk(root: &Path, stop: &AtomicBool) -> Option<(u64, bool)> {
    use std::path::PathBuf;

    const BUF_BYTES: usize = 64 * 1024;
    /// 目录层数上限：重解析点已经跳过（不会自环），这里只是防御异常深的树。
    const MAX_DEPTH: usize = 64;

    let mut buf = vec![0u8; BUF_BYTES];
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut total: u64 = 0;
    let mut partial = false;
    // 第一个目录就打不开（没权限 / 已删除 / 设备忙）：按「下界 0」处理，
    // 与递归版的 `read_dir` 失败一致。
    let mut opened_any = false;

    while let Some((dir, depth)) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return Some((total, true));
        }
        let Some((children, bytes, skipped)) = read_dir_bulk(&dir, &mut buf, stop) else {
            partial = true;
            continue;
        };
        opened_any = true;
        total = total.saturating_add(bytes);
        partial |= skipped;
        if depth >= MAX_DEPTH {
            if !children.is_empty() {
                partial = true;
            }
            continue;
        }
        for name in children {
            stack.push((dir.join(name), depth + 1));
        }
    }
    if !opened_any {
        // 一个目录都没读成：让调用方去走递归版，它会给出同样的「下界 0」，
        // 但至少路径行为一致（例如根目录是文件、或需要别的打开方式）。
        return None;
    }
    Some((total, partial))
}

/// 打开目录句柄（只读列表，不允许写）。
///
/// 先按普通路径试一次；失败再试 `\\?\` 前缀（超长路径的唯一写法）。
/// **不能只写普通路径**：`std::fs::read_dir` 自己会处理超长路径，退回递归版
/// 之前这里要是先失败，长路径的子树就会被当成「统计不到」，与以前不一致。
#[cfg(windows)]
fn open_dir(dir: &Path) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let try_open = |wide: &[u16]| -> Option<windows_sys::Win32::Foundation::HANDLE> {
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE).then_some(h)
    };

    let plain: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    if let Some(h) = try_open(&plain) {
        return Some(h);
    }
    // 超长路径 / 含尾点尾空格的写法：UNC 要 `\\?\UNC\server\...`。
    let units: Vec<u16> = dir.as_os_str().encode_wide().collect();
    let mut verbatim: Vec<u16> = Vec::with_capacity(units.len() + 8);
    if units.len() > 2 && units[0] == b'\\' as u16 && units[1] == b'\\' as u16 {
        verbatim.extend("\\\\?\\UNC\\".encode_utf16());
        verbatim.extend_from_slice(&units[2..]);
    } else {
        verbatim.extend("\\\\?\\".encode_utf16());
        verbatim.extend_from_slice(&units);
    }
    verbatim.push(0);
    try_open(&verbatim)
}

/// 读完**一个**目录：返回 (要进去的子目录名, 本目录文件的字节合计, 是否有跳过)。
#[cfg(windows)]
fn read_dir_bulk(
    dir: &Path,
    buf: &mut [u8],
    stop: &AtomicBool,
) -> Option<(Vec<std::ffi::OsString>, u64, bool)> {
    use std::os::windows::ffi::OsStringExt as _;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_NO_MORE_FILES};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandleEx, FileFullDirectoryInfo, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FULL_DIR_INFO,
    };

    let Some(handle) = open_dir(dir) else {
        return None;
    };

    let mut children: Vec<std::ffi::OsString> = Vec::new();
    let mut bytes: u64 = 0;
    let mut partial = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            partial = true;
            break;
        }
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileFullDirectoryInfo,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
            )
        };
        if ok == 0 {
            // `ERROR_NO_MORE_FILES` = 正常读完；别的错误说明这份列表不完整。
            if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
                partial = true;
            }
            break;
        }
        let mut off = 0usize;
        loop {
            let info = unsafe { &*(buf.as_ptr().add(off) as *const FILE_FULL_DIR_INFO) };
            let name_len = (info.FileNameLength / 2) as usize;
            // 记录自带的长度**不能全信**：`from_raw_parts` 不做任何边界检查，
            // 一旦越界就是读一段别人的内存。宁可把这份列表当成不完整。
            //
            // `size_of::<FILE_FULL_DIR_INFO>()` 里已经含了 `FileName[1]` 那 2 字节，
            // 所以记录头 = 它减去 2。
            let header = std::mem::size_of::<FILE_FULL_DIR_INFO>() - 2;
            if name_len == 0 || off + header + name_len * 2 > buf.len() {
                partial = true;
                break;
            }
            let name = unsafe { std::slice::from_raw_parts(info.FileName.as_ptr(), name_len) };
            let dots = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dots {
                let attrs = info.FileAttributes;
                if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    // 子目录：重解析点（Junction / 挂载点 / 符号链接）与云占位
                    // 一律不进去 —— 与递归版一致，前者会自环、后者会把文件从
                    // 云端拉下来。
                    if attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_RECALL) != 0 {
                        partial = true;
                    } else {
                        children.push(std::ffi::OsString::from_wide(name));
                    }
                } else {
                    // 文件：`EndOfFile` 就是大小（递归版用的是 `meta.len()`）。
                    bytes = bytes.saturating_add(info.EndOfFile.max(0) as u64);
                }
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            off += info.NextEntryOffset as usize;
            if off + std::mem::size_of::<FILE_FULL_DIR_INFO>() - 2 > buf.len() {
                partial = true;
                break;
            }
        }
    }
    unsafe { CloseHandle(handle) };
    Some((children, bytes, partial))
}

/// 递归计算文件夹总大小（逐条 `read_dir` + `symlink_metadata`）。
///
/// 只在 [`dir_size_bulk`] 用不了时兜底（非 Windows 目标 / 卷不认那个信息类）。
fn calculate_dir_size_walk(dir: &Path, stop: &AtomicBool) -> (u64, bool) {
    if stop.load(Ordering::Relaxed) {
        return (0, true);
    }

    // 根节点防御：若目标自身即为 Junction/Reparse Point（如自环入口），直接跳过
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(dir) {
            if (meta.file_attributes() & 0x400) != 0 {
                dirsize_trace(format!("skip reparse ROOT: {}", dir.display()));
                return (0, true);
            }
        }
    }

    let Ok(read_dir) = std::fs::read_dir(dir) else {
        // 无法读取（如 Access Denied 无权限、设备忙等）-> 标为 partial 下界
        return (0, true);
    };

    let mut total: u64 = 0;
    let mut is_partial = false;

    for entry in read_dir.flatten() {
        if stop.load(Ordering::Relaxed) {
            return (total, true);
        }
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            is_partial = true;
            continue;
        };

        if meta.is_dir() {
            // 仅目录需跳过 Junction 重解析点（防 Application Data 等自环死循环）；
            // 普通文件即使带虚拟化重解析点标记（Office C2R / WindowsApps 的
            // exe/dll）也应正常计入体积，故文件不在跳过之列。
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if (meta.file_attributes() & (0x400 | FILE_ATTRIBUTE_RECALL)) != 0 {
                    dirsize_trace(format!(
                        "skip reparse/cloud placeholder: {}",
                        entry.path().display()
                    ));
                    is_partial = true; // 存在未统计的子树，整体标记为下界
                    continue;
                }
            }
            #[cfg(not(windows))]
            {
                if meta.file_type().is_symlink() {
                    is_partial = true;
                    continue;
                }
            }
            let (child_sz, child_partial) = calculate_dir_size_walk(&entry.path(), stop);
            total = total.saturating_add(child_sz);
            if child_partial {
                is_partial = true;
            }
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    (total, is_partial)
}

#[cfg(test)]
mod network_path_tests {
    use super::is_network_path_text;

    #[test]
    fn unc_and_forward_slash_are_network() {
        assert!(is_network_path_text(r"\\server\share"));
        assert!(is_network_path_text(r"\\192.168.1.5\Video\bsf"));
        assert!(is_network_path_text("//server/share"));
    }

    /// verbatim 本地路径（`\\?\C:\...`）不该被当成网络路径，
    /// 而 verbatim UNC（`\\?\UNC\...`）仍然是。
    #[test]
    fn verbatim_prefix_is_judged_by_target() {
        assert!(!is_network_path_text(r"\\?\C:\Users"));
        assert!(is_network_path_text(r"\\?\UNC\server\share"));
    }

    #[test]
    fn remote_detection_covers_unc_and_drive_letters() {
        use super::is_remote_path;
        use std::path::Path;
        // UNC 文本一律算远端（这条判断与平台无关）。
        assert!(is_remote_path(Path::new(r"\\192.168.1.5\Video\bsf")));
        assert!(is_remote_path(Path::new(r"//server/share/a")));
        // 本机不存在的盘符不该被误判成远端（非 Windows 宿主恒为 false）。
        assert!(!is_remote_path(Path::new(r"Z:\不存在的盘")));
        assert!(!is_remote_path(Path::new(r"D:\下载")));
    }

    #[test]
    fn loose_path_compare_ignores_case_and_separators() {
        use super::same_path_loose;
        use std::path::Path;
        assert!(same_path_loose(
            Path::new(r"C:\Users\Captain\Downloads\a.zip"),
            Path::new(r"c:/users/captain/downloads/A.ZIP")
        ));
        assert!(same_path_loose(Path::new(r"D:\下载\"), Path::new(r"D:\下载")));
        assert!(!same_path_loose(Path::new(r"C:\a\b"), Path::new(r"C:\a\c")));
        // 根目录不能被当成「去掉分隔符后」的空串。
        assert!(!same_path_loose(Path::new(r"D:\"), Path::new(r"C:\")));
    }

    #[test]
    fn local_paths_are_not_network() {
        assert!(!is_network_path_text(r"C:\Users"));
        assert!(!is_network_path_text(r"D:\"));
        assert!(!is_network_path_text(""));
        assert!(!is_network_path_text(r"\wslx"));
    }
}

#[cfg(test)]
mod tests {
    /// 回收站这类虚拟根要被认出来：它 stat 会报 `NotFound`，不能当「目录被删了」。
    #[test]
    fn virtual_roots_are_recognised() {
        assert!(super::is_virtual_path(
            crate::fs::drives::recycle_virtual_path().as_path()
        ));
        assert!(!super::is_virtual_path(std::path::Path::new("C:\\Windows")));
        assert!(!super::is_virtual_path(std::path::Path::new("\\\\nas\\share")));
    }

    use super::*;
    use std::time::SystemTime;

    /// 「在里面」不能把同名前缀的兄弟目录吃进来（`C:\ab` 不在 `C:\a` 里），
    /// 大小写 / 正反斜杠 / 末尾分隔符都不计较，盘符根也一样。
    #[test]
    fn descendant_is_strict_about_the_separator() {
        let p = |t: &str| std::path::PathBuf::from(t);
        assert!(is_descendant_loose(&p(r"C:\Users"), &p(r"C:\Users\captain")));
        assert!(is_descendant_loose(&p(r"C:\Users"), &p("c:/users/captain/x.txt")));
        assert!(is_descendant_loose(&p(r"C:\Users\"), &p(r"C:\Users\captain")));
        assert!(!is_descendant_loose(&p(r"C:\a"), &p(r"C:\ab")));
        assert!(!is_descendant_loose(&p(r"C:\Users"), &p(r"C:\Users")));
        assert!(is_descendant_loose(&p(r"D:\"), &p(r"D:\Videos")));
        assert!(!is_descendant_loose(&p(r"D:\Videos"), &p(r"D:\")));
    }

    #[test]
    fn dirs_sort_first_then_by_name() {
        let mut entries = vec![
            test_entry("b.txt", false, 10),
            test_entry("a.txt", false, 20),
            test_entry("zeta", true, 0),
            test_entry("alpha", true, 0),
        ];
        sort_entries(&mut entries, SortState::default());
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zeta", "a.txt", "b.txt"]);
    }

    #[test]
    fn descending_reverses_within_group() {
        let mut entries = vec![test_entry("a", false, 1), test_entry("b", false, 2)];
        sort_entries(
            &mut entries,
            SortState {
                key: SortKey::Size,
                ascending: false,
            },
        );
        assert_eq!(entries[0].name, "b");
    }

    #[test]
    fn path_sort_prefers_recycle_original_path() {
        // 回收站条目的 path 是 Shell 内部 id，按它排毫无意义；有删除前原始路径
        // 时必须按原始路径排，否则「路径」列的顺序和显示的文字对不上。
        let mut a = test_entry("a.txt", false, 1);
        a.original_path = Some(std::path::PathBuf::from(r"D:\zoo\a.txt"));
        let mut b = test_entry("b.txt", false, 1);
        b.original_path = Some(std::path::PathBuf::from(r"C:\cat\b.txt"));
        let mut entries = vec![a, b];
        sort_entries(
            &mut entries,
            SortState {
                key: SortKey::Path,
                ascending: true,
            },
        );
        assert_eq!(entries[0].name, "b.txt");
    }

    #[test]
    fn natural_order_puts_numbers_in_order() {
        let mut entries = vec![
            test_entry("file10.txt", false, 1),
            test_entry("file2.txt", false, 1),
            test_entry("file1.txt", false, 1),
        ];
        sort_entries(&mut entries, SortState::default());
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["file1.txt", "file2.txt", "file10.txt"]);
    }

    #[test]
    fn drive_key_sorts_by_letter() {
        // 此电脑：主键是「盘符」，按 C/D/E 顺序排。
        // 卷标特意与盘符顺序不同，用来区分「按名称」和「按盘符」。
        let make = |letter: char, label: &str| {
            let mut e = test_entry(label, true, 0);
            e.path = std::path::PathBuf::from(format!("{letter}:\\"));
            e.style = crate::fs::entry::IconStyle::Disk;
            e
        };
        let mut entries = vec![
            make('E', "备份 (E:)"),
            make('D', "linux (D:)"),
            make('C', "本地磁盘 (C:)"),
        ];
        sort_entries(
            &mut entries,
            SortState {
                key: SortKey::Drive,
                ascending: true,
            },
        );
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["本地磁盘 (C:)", "linux (D:)", "备份 (E:)"]);
    }

    #[test]
    fn filter_is_case_insensitive_substring() {
        let entries = vec![
            test_entry("Readme.md", false, 1),
            test_entry("main.rs", false, 1),
        ];
        assert_eq!(filter_entries(&entries, "MD"), vec![0]);
        assert_eq!(filter_entries(&entries, "  "), vec![0, 1]);
    }

    #[test]
    fn systemtime_roundtrip_smoke() {
        let t = SystemTime::now();
        let _ = super::super::time::format_local(t);
    }

    /// 标签标题 / 最近访问 / 快速访问都取「最后一段」。
    /// UNC 共享根的最后一段属于 Prefix，`file_name()` 拿不到，必须靠 leaf_name 兜底。
    #[test]
    fn leaf_name_handles_unc_roots() {
        assert_eq!(super::leaf_name(Path::new(r"\\192.168.1.5\abc")), "abc");
        assert_eq!(super::leaf_name(Path::new(r"\\192.168.1.5\abc\")), "abc");
        assert_eq!(super::leaf_name(Path::new(r"\\192.168.1.5\abc\def")), "def");
        // 服务器根本身就是它的「名字」。
        assert_eq!(super::leaf_name(Path::new(r"\\192.168.1.5")), "192.168.1.5");
        assert_eq!(super::leaf_name(Path::new(r"\\192.168.1.5\")), "192.168.1.5");
    }

    #[test]
    fn leaf_name_keeps_local_behaviour() {
        assert_eq!(super::leaf_name(Path::new(r"D:\重")), "重");
        assert_eq!(super::leaf_name(Path::new(r"D:\重\素晴")), "素晴");
        // 盘根保持原样（沿用历史行为，未做改动）。
        assert_eq!(super::leaf_name(Path::new(r"C:\")), r"C:\");
    }
}
