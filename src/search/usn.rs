//! 变更日志（NTFS USN journal）追赶：把「Rove 关着的时候」发生的变化补进索引。
//!
//! 没有这一步，关着期间的增删只能靠整盘重扫补齐 —— 大盘上那是几分钟的机械盘
//! 噪音，而且每次开 Rove 都要付一次。日志是文件系统自己记的流水账，关机也在
//! 写；我们只要记住「上次读到哪」（[`Cursor`]），下次从那儿接着读就行。
//!
//! 分工：
//! - 读日志需要管理员权限，所以读写都在**一次性的提权子进程**里做（和建索引
//!   的那一个进程，见 `elevated`）。它把结果写成每盘一个小文件；
//! - 主程序保持普通权限，只负责把那些变化收进内存增量、更新游标。
//!
//! 兜底：日志被覆盖 / 卷上的日志重建过 / 没拿到授权 → 该轮退回整盘重扫
//! （调用方看到 [`Outcome::lost`] 就这么做）。绝不允许「读不出来」被当成
//! 「没有变化」，那样关着期间建的文件会一直搜不到。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 日志位置。`journal_id` 在日志被删除重建时会变，旧的游标随之作废。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub journal_id: u64,
    pub next_usn: i64,
}

/// 一块盘的追赶结果（子进程侧）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Resumed,
    /// 日志对不上（被覆盖 / 重建 / 卷换了）：这块盘得重扫。
    Lost,
    /// 读不了（非 NTFS、日志没启用、没有权限）。
    Unavailable,
}

/// 子进程交回来的东西：一块盘一条。
#[derive(Default)]
pub struct Outcome {
    /// 追上的盘：卷标 + 新游标 + 变化条数。
    pub resumed: Vec<(u8, Cursor, usize)>,
    /// 追不上的盘：调用方要把它们重扫一遍。
    pub lost: Vec<u8>,
    /// 有结果文件被读回来（哪怕全是 lost）。一个都没有 = 子进程没跑成。
    pub any: bool,
}

/// 变更文件的魔数；格式变了就 +1，旧文件直接作废（重扫一次即可）。
const FILE_MAGIC: &[u8; 8] = b"ROVEUSN1";

/// 只关心「名字出现 / 消失」这几种原因：改内容、改属性都不影响能否搜到，
/// 而且它们会把日志刷满（我们自己的日志文件就一直在写）。
#[cfg(windows)]
const fn reason_mask() -> u32 {
    // FILE_CREATE | FILE_DELETE | RENAME_OLD_NAME | RENAME_NEW_NAME | HARD_LINK_CHANGE
    0x0000_0100 | 0x0000_0200 | 0x0000_1000 | 0x0000_2000 | 0x0001_0000
}

/// 一块盘最多应用多少条变化。超过就当成「变化太多」→ 重扫更划算。
const MAX_RECORDS: usize = 400_000;

/// 「整个目录搬进来了」时要补列的内容上限；超过就退回重扫，不猜。
const MAX_WALK: usize = 20_000;

/// 记录编码：`kind(1) + flags(1) + len(4) + 路径字节`。
/// `kind` 0 = 删掉、1 = 出现/改名；`flags` 第 0 位表示这是目录（整个目录删掉时
/// 要把它的子孙一并从结果里剔掉）。
const REC_HEAD: usize = 6;

fn cache_dir() -> PathBuf {
    crate::search::index::cache_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// 游标文件（普通权限也要读写，所以和索引文件放一起）。
pub fn cursor_path(vol: u8) -> PathBuf {
    cache_dir().join(format!("index.{}.cursor", vol as char))
}

/// 子进程交回来的变更文件。
fn change_path(vol: u8) -> PathBuf {
    cache_dir().join(format!("index.{}.usn", vol as char))
}

/// 「这一轮扫到的起点」先写在这里，等这块盘的索引真的装上去了再改成正式游标。
///
/// 直接写正式游标是不行的：这一轮要是被新的一轮顶掉（改设置、手动重扫），
/// 装上去的还是旧索引，游标却已经往前跳了 —— 旧的索引 + 新的游标 = 中间那段
/// 变化永远追不回来。
fn staged_cursor_path(vol: u8) -> PathBuf {
    cache_dir().join(format!("index.{}.next.cursor", vol as char))
}

pub fn write_staged_cursor(vol: u8, cursor: Cursor) {
    let path = staged_cursor_path(vol);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, format!("{} {}\n", cursor.journal_id, cursor.next_usn));
}

/// 这块盘的索引装好了：把暂存的游标转正（没有就保持原样）。
pub fn promote_staged_cursor(vol: u8) {
    let staged = staged_cursor_path(vol);
    if staged.exists() {
        let _ = std::fs::remove_file(cursor_path(vol));
        let _ = std::fs::rename(&staged, cursor_path(vol));
    }
}

/// 丢掉暂存游标（这一轮作废 / 退回逐层遍历）。
pub fn discard_staged_cursor(vol: u8) {
    let _ = std::fs::remove_file(staged_cursor_path(vol));
}

/// 清掉所有上一轮遗留的结果文件（半成品清理：父进程被强杀时它们会留下来）。
pub fn discard_all_results() {
    for vol in b'A'..=b'Z' {
        let _ = std::fs::remove_file(change_path(vol));
    }
}

/// 清掉所有暂存游标（建库开始时的半成品清理）。
pub fn discard_all_staged_cursors() {
    for vol in b'A'..=b'Z' {
        discard_staged_cursor(vol);
    }
}

fn vol_of(root: &Path) -> u8 {
    root.to_string_lossy()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase() as u8)
        .filter(|c| c.is_ascii_uppercase())
        .unwrap_or(0)
}

pub fn read_cursor(vol: u8) -> Option<Cursor> {
    let text = std::fs::read_to_string(cursor_path(vol)).ok()?;
    let mut parts = text.split_whitespace();
    let journal_id = parts.next()?.parse().ok()?;
    let next_usn = parts.next()?.parse().ok()?;
    Some(Cursor {
        journal_id,
        next_usn,
    })
}

pub fn write_cursor(vol: u8, cursor: Cursor) {
    let path = cursor_path(vol);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 纯文本：出问题时能直接打开看一眼，比二进制省事。
    let _ = std::fs::write(&path, format!("{} {}\n", cursor.journal_id, cursor.next_usn));
}

pub fn clear_cursor(vol: u8) {
    let _ = std::fs::remove_file(cursor_path(vol));
}

/// 有没有任何一块盘留下过游标（没有就说明还没建过库，直接用不着追赶）。
pub fn has_cursors(roots: &[PathBuf]) -> bool {
    roots
        .iter()
        .map(|r| vol_of(r))
        .any(|v| v != 0 && cursor_path(v).exists())
}

/// 把子进程交回来的变更文件全部收掉，返回结果（文件读完即删）。
pub fn collect() -> Outcome {
    let mut out = Outcome::default();
    for vol in b'A'..=b'Z' {
        let path = change_path(vol);
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let _ = std::fs::remove_file(&path);
        out.any = true;
        match decode(&raw) {
            Some((Status::Resumed, Some(cursor), changes)) => {
                crate::search::index::apply_usn_changes(&changes);
                out.resumed.push((vol, cursor, changes.len()));
            }
            // 没游标却报「追上了」= 文件写坏了，同样按读不出来处理。
            Some((Status::Lost, _, _))
            | Some((Status::Unavailable, _, _))
            | Some((Status::Resumed, None, _)) => out.lost.push(vol),
            // 文件写坏了：当成读不出来，让这块盘重扫，别当「没变化」。
            None => out.lost.push(vol),
        }
    }
    out
}

/// 编码一个结果文件。`changes` 为空时只写状态和游标。
fn encode(status: Status, cursor: Option<Cursor>, changes: &[Change]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + changes.len() * 64);
    out.extend_from_slice(FILE_MAGIC);
    out.push(match status {
        Status::Resumed => 0,
        Status::Lost => 1,
        Status::Unavailable => 2,
    });
    let (journal_id, next_usn) = cursor.map_or((0, 0), |c| (c.journal_id, c.next_usn));
    out.extend_from_slice(&journal_id.to_le_bytes());
    out.extend_from_slice(&next_usn.to_le_bytes());
    for c in changes {
        let text = c.path.to_string_lossy();
        let bytes = text.as_bytes();
        let len = bytes.len().min(u32::MAX as usize);
        out.push(if c.removed { 0 } else { 1 });
        out.push(u8::from(c.is_dir));
        out.extend_from_slice(&(len as u32).to_le_bytes());
        out.extend_from_slice(&bytes[..len]);
    }
    out
}

/// 解码一个结果文件；格式不认识返回 `None`（调用方按「读不出来」处理）。
fn decode(raw: &[u8]) -> Option<(Status, Option<Cursor>, Vec<Change>)> {
    if raw.len() < 8 + 1 + 16 || &raw[..8] != FILE_MAGIC {
        return None;
    }
    let status = match raw[8] {
        0 => Status::Resumed,
        1 => Status::Lost,
        2 => Status::Unavailable,
        _ => return None,
    };
    let journal_id = u64::from_le_bytes(raw[9..17].try_into().ok()?);
    let next_usn = i64::from_le_bytes(raw[17..25].try_into().ok()?);
    let cursor = (status == Status::Resumed).then_some(Cursor {
        journal_id,
        next_usn,
    });
    let mut changes = Vec::new();
    let mut at = 25usize;
    while at + REC_HEAD <= raw.len() {
        let removed = raw[at] == 0;
        let is_dir = raw[at + 1] & 1 != 0;
        let len = u32::from_le_bytes(raw[at + 2..at + 6].try_into().ok()?) as usize;
        let from = at + REC_HEAD;
        let to = from + len;
        if to > raw.len() {
            break; // 半条记录：写到一半被打断
        }
        let text = String::from_utf8_lossy(&raw[from..to]).into_owned();
        if !text.is_empty() {
            changes.push(Change {
                path: PathBuf::from(text),
                removed,
                is_dir,
            });
        }
        at = to;
    }
    Some((status, cursor, changes))
}

/// 一条变化：路径 + 是不是「没了」。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub removed: bool,
    pub is_dir: bool,
}

/// 子进程入口：每块盘从游标追一次，把结果写成文件，然后退出。
///
/// 退出码：0 至少追上一块盘；3 一块都没追上（没游标 / 没权限 / 日志不可用）
/// —— 调用方看到这个就退回整盘重扫，行为与没有日志时完全一致。
pub fn run_child() -> i32 {
    let roots = crate::search::index::list_roots();
    if !has_cursors(&roots) {
        crate::logln!("usn-child: no cursor yet (index not built), nothing to catch up");
        return 3;
    }
    let stop = AtomicBool::new(false);
    let mut resumed = 0usize;
    for root in &roots {
        let vol = vol_of(root);
        if vol == 0 {
            continue;
        }
        let Some(saved) = read_cursor(vol) else {
            continue;
        };
        let (status, cursor, changes) = catch_up_drive(vol, saved, &stop);
        if status == Status::Resumed {
            resumed += 1;
        }
        let path = change_path(vol);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&path, encode(status, cursor, &changes)).is_err() {
            crate::logln!("!! usn-child: cannot write result for {}", vol as char);
        }
    }
    if resumed == 0 {
        crate::logln!("usn-child: no drive could be caught up");
        return 3;
    }
    0
}

/// 从游标把一块盘追到现在。
#[cfg(windows)]
fn catch_up_drive(
    vol: u8,
    saved: Cursor,
    stop: &AtomicBool,
) -> (Status, Option<Cursor>, Vec<Change>) {
    use usn_journal_rs::journal::{EnumOptions, UsnJournal};
    use usn_journal_rs::volume::Volume;

    let letter = vol as char;
    let Ok(volume) = Volume::from_drive_letter(letter) else {
        crate::logln!("usn-child: {} is not a journaled volume, skipped", letter);
        return (Status::Unavailable, None, Vec::new());
    };
    let journal = UsnJournal::new(&volume);
    // `false` = 日志没启用就算了，不要替用户在盘上建一个。
    let Ok(data) = journal.query(false) else {
        crate::logln!("usn-child: {} journal not available", letter);
        return (Status::Unavailable, None, Vec::new());
    };
    // 游标取自「开始读之前」：读的过程中发生的变化下次再追，宁可重复不可漏。
    let now = Cursor {
        journal_id: data.journal_id,
        next_usn: data.next_usn,
    };
    if data.journal_id != saved.journal_id {
        crate::logln!(
            "usn-child: {} journal was recreated (id {} -> {}), rebuild",
            letter,
            saved.journal_id,
            data.journal_id
        );
        return (Status::Lost, None, Vec::new());
    }
    if saved.next_usn < data.first_usn || saved.next_usn > data.next_usn {
        crate::logln!(
            "usn-child: {} cursor {} outside journal [{}, {}], rebuild",
            letter,
            saved.next_usn,
            data.first_usn,
            data.next_usn
        );
        return (Status::Lost, None, Vec::new());
    }
    let options = EnumOptions {
        start_usn: saved.next_usn,
        reason_mask: reason_mask(),
        only_on_close: false,
        timeout: 0,
        wait_for_more: false,
        buffer_size: 256 * 1024,
    };
    let Ok(iter) = journal.iter_with_options(options) else {
        crate::logln!("usn-child: {} journal read failed to start", letter);
        return (Status::Lost, None, Vec::new());
    };
    let mut resolver = volume.path_resolver_with_cache();
    let mut changes: Vec<Change> = Vec::new();
    let mut dirs_to_walk: Vec<PathBuf> = Vec::new();
    let mut seen = 0usize;
    let mut unresolved = 0usize;
    for entry in iter {
        if stop.load(Ordering::Relaxed) {
            return (Status::Lost, None, Vec::new());
        }
        let Ok(entry) = entry else {
            // 读到一半出错（日志被覆盖之类）：这块盘不能算追上了。
            crate::logln!("usn-child: {} journal read error, rebuild", letter);
            return (Status::Lost, None, Vec::new());
        };
        seen += 1;
        if seen > MAX_RECORDS {
            crate::logln!("usn-child: {} too many changes (>{MAX_RECORDS}), rebuild", letter);
            return (Status::Lost, None, Vec::new());
        }
        let Some(removed) = classify(entry.reason) else {
            continue;
        };
        let Some(path) = resolver.resolve_path(&entry) else {
            // 父目录也没了（整棵子树被删）：真的查不出来，只能重扫这块盘。
            unresolved += 1;
            continue;
        };
        let is_dir = entry.is_dir();
        changes.push(Change {
            path: path.clone(),
            removed,
            is_dir,
        });
        // 整个目录搬进来 / 改名进来：里面的东西不会各有一条记录，得自己列。
        if !removed && is_dir {
            dirs_to_walk.push(path);
        }
    }
    let names = crate::search::index::DirNames::from_config();
    for dir in dirs_to_walk {
        if !walk_into(&dir, &names, &mut changes, stop) {
            crate::logln!("usn-child: {} subtree {dir:?} too large, rebuild", letter);
            return (Status::Lost, None, Vec::new());
        }
    }
    crate::logln!(
        "usn-child: {} caught up {} change(s) from {}{}",
        letter,
        changes.len(),
        saved.next_usn,
        if unresolved > 0 {
            format!(" ({unresolved} record(s) without a parent)")
        } else {
            String::new()
        }
    );
    (Status::Resumed, Some(now), changes)
}

#[cfg(not(windows))]
fn catch_up_drive(
    _vol: u8,
    _saved: Cursor,
    _stop: &AtomicBool,
) -> (Status, Option<Cursor>, Vec<Change>) {
    (Status::Unavailable, None, Vec::new())
}

/// 一条日志记录要不要算进「能不能搜到」：`Some(removed)` / `None` = 不关心。
///
/// 改名会出两条记录（旧名一条、新名一条），各算各的正好——旧名标删、新名补上。
fn classify(reason: u32) -> Option<bool> {
    const FILE_CREATE: u32 = 0x0000_0100;
    const FILE_DELETE: u32 = 0x0000_0200;
    const RENAME_OLD: u32 = 0x0000_1000;
    const RENAME_NEW: u32 = 0x0000_2000;
    const HARD_LINK: u32 = 0x0001_0000;
    if reason & FILE_DELETE != 0 || reason & RENAME_OLD != 0 {
        return Some(true);
    }
    if reason & FILE_CREATE != 0 || reason & RENAME_NEW != 0 || reason & HARD_LINK != 0 {
        return Some(false);
    }
    None
}

/// 把一个刚搬进来的目录列一遍（超过上限返回 false，调用方退回重扫）。
fn walk_into(
    root: &Path,
    names: &crate::search::index::DirNames,
    out: &mut Vec<Change>,
    stop: &AtomicBool,
) -> bool {
    // 日志的目录位也包括联接。根本身已有一条变更，只给真实目录补子项。
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return true;
    }
    let mut stack = vec![root.to_path_buf()];
    let mut budget = MAX_WALK;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if budget == 0 {
                return false;
            }
            budget -= 1;
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            let is_dir = crate::fs::entry::is_dir_entry(kind);
            // 名单里的目录（node_modules 之类）本来就不进索引，搬进来也别列。
            if is_dir
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| names.matches(n))
            {
                continue;
            }
            out.push(Change {
                path: path.clone(),
                removed: false,
                is_dir,
            });
            if kind.is_dir() {
                stack.push(path);
            }
        }
    }
    true
}

/// 这块盘现在能读日志吗（子进程建完索引后用一次，把游标记下来）。
#[cfg(windows)]
pub fn current_cursor(volume: &usn_journal_rs::volume::Volume) -> Option<Cursor> {
    let data = usn_journal_rs::journal::UsnJournal::new(volume)
        .query(false)
        .ok()?;
    Some(Cursor {
        journal_id: data.journal_id,
        next_usn: data.next_usn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn catch_up_lists_junctions_without_walking_their_targets() {
        let root = std::env::temp_dir().join(format!("rove-usn-link-{}", std::process::id()));
        let parent = root.join("parent");
        let alias = parent.join("alias");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        std::fs::write(root.join(r"real\only-once.txt"), b"data").unwrap();
        let output = std::process::Command::new("cmd.exe")
            .current_dir(&root)
            .args(["/d", "/c", "mklink", "/j", r"parent\alias", "real"])
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let names = crate::search::index::DirNames::from_names(&[]);
        let stop = AtomicBool::new(false);
        let mut direct = Vec::new();
        let mut nested = Vec::new();
        assert!(walk_into(&alias, &names, &mut direct, &stop));
        assert!(walk_into(&parent, &names, &mut nested, &stop));
        std::fs::remove_dir(&alias).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(direct.is_empty(), "补扫联接时不应读到目标里的文件");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].path, alias);
        assert!(nested[0].is_dir);
    }

    #[test]
    fn reasons_map_to_appear_and_disappear() {
        assert_eq!(classify(0x0000_0100), Some(false), "FILE_CREATE = 出现");
        assert_eq!(classify(0x0000_0200), Some(true), "FILE_DELETE = 没了");
        assert_eq!(classify(0x0000_1000), Some(true), "改名 = 旧名没了");
        assert_eq!(classify(0x0000_2000), Some(false), "改名 = 新名出现");
        assert_eq!(classify(0x0000_0002), None, "只有 CLOSE 不关心");
        assert_eq!(classify(0x0000_0004 | 0x0000_0008), None, "改数据不关心");
        // 删除 + 关闭 一起报也要认出来。
        assert_eq!(classify(0x0000_0202), Some(true));
    }

    #[test]
    fn a_result_file_round_trips() {
        let changes = vec![
            Change {
                path: PathBuf::from("C:\\a\\new.txt"),
                removed: false,
                is_dir: false,
            },
            Change {
                path: PathBuf::from("C:\\a\\gone.txt"),
                removed: true,
                is_dir: true,
            },
        ];
        let cursor = Cursor {
            journal_id: 0x1122_3344,
            next_usn: 987_654,
        };
        let raw = encode(Status::Resumed, Some(cursor), &changes);
        let (status, got_cursor, got) = decode(&raw).expect("应能解回来");
        assert_eq!(status, Status::Resumed);
        assert_eq!(got_cursor, Some(cursor));
        assert_eq!(got, changes);
    }

    #[test]
    fn a_lost_result_carries_no_cursor() {
        let raw = encode(Status::Lost, None, &[]);
        let (status, cursor, changes) = decode(&raw).expect("应能解回来");
        assert_eq!(status, Status::Lost);
        assert_eq!(cursor, None);
        assert!(changes.is_empty());
    }

    #[test]
    fn a_truncated_file_keeps_what_is_readable() {
        let changes = vec![Change {
            path: PathBuf::from("C:\\x.txt"),
            removed: false,
            is_dir: false,
        }];
        let cursor = Cursor {
            journal_id: 1,
            next_usn: 2,
        };
        let mut raw = encode(Status::Resumed, Some(cursor), &changes);
        raw.truncate(raw.len() - 2); // 最后一条写了一半
        let (status, got_cursor, got) = decode(&raw).expect("文件头还在就能读");
        assert_eq!(status, Status::Resumed);
        assert_eq!(got_cursor, Some(cursor));
        assert!(got.is_empty(), "半条记录要丢掉");
    }

    #[test]
    fn a_foreign_file_is_not_mistaken_for_an_empty_one() {
        assert!(decode(b"not a usn file at all").is_none());
    }
}
