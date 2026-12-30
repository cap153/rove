//! 增量落盘：索引让出内存（空闲 / 托盘待机）之后的变化写在这个小文件里。
//!
//! 为什么不是「把增量直接并进索引文件」：索引的布局是「头 + 定长记录 + 字符串池」，
//! 池子在末尾，新增一条要插在池子前面 —— 等于整份重写（几百万条就是几百 MB，
//! 机械盘上根本不能这么干）。所以增量单独存，读的时候和索引一起用。
//!
//! 为什么不干脆一直放内存：用户明确不要「托盘待机时还占着几 MB」。所以分工是
//! **索引在内存里的时候增量也在内存里（查询要快），索引让出去之后就地写盘**。
//!
//! 文件是**只追加**的：进程被打断最多丢最后一批，前面的记录仍然完整可读。
//! 读回来时每一条都要 `stat` 验一遍 —— 待机期间文件可能已经被别的程序删了，
//! 这个小文件自己不知道。

use std::io::{Read, Write};
use std::path::PathBuf;

use super::usn::Change;

/// 文件头：魔数 + 版本。改格式就 +1，旧文件直接作废（重新扫一遍即可）。
const MAGIC: &[u8; 8] = b"ROVEDLT1";
const VERSION: u32 = 1;

/// 超过这个大小就先「去重压实」：待机时的变化大多是同一批文件反复改
/// （浏览器缓存、临时目录），按路径合并就能把它缩回去。压实之后
/// 还超过 `HARD_MAX_BYTES` 才整份作废、让索引重扫一次。
const HARD_MAX_BYTES: u64 = 32 * 1024 * 1024;
/// 超过这个大小就例行压实（不重建，只是改写得更紧凑）。
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// 记录格式：`kind(1) + is_dir(1) + len(4) + 路径字节`
const REC_HEAD: usize = 6;

fn path() -> PathBuf {
    crate::search::index::cache_path().with_file_name("index.delta.bin")
}

/// 这个文件的所有读写都走它：两块盘的监视线程、让出内存那一刻、退出收尾
/// 会同时碰同一个文件，两个 `write_all` 交错就是一串坏记录。
fn file_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 追加一批变更。文件不存在时顺手写头。
///
/// 写盘失败只记一行日志：增量是「让结果更新鲜」的加速器，坏了就退回按需重扫，
/// 不该影响搜索本身。
pub fn append(changes: &[Change]) -> bool {
    if changes.is_empty() {
        return true;
    }
    let (ok, rebuild) = {
        let _guard = file_lock();
        append_locked(changes)
    };
    // 触发重建要放在锁外：`rebuild_full` 会回头 `discard()` 这个文件，同一个
    // 锁再要一次就是自己把自己锁死。
    if rebuild {
        crate::search::index::request_full_rebuild();
    }
    ok
}

/// 追加的实现；返回「写成功没有」和「要不要让索引重建一次」。
fn append_locked(changes: &[Change]) -> (bool, bool) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    // 压实最多每 30 秒做一次：压实之后要是还有一批「互不相同的路径」让它继续
    // 长（解压一个大包），逐次重写整个文件就等于把写盘量放大好几倍。长到
    // `HARD_MAX_BYTES` 就直接作废重扫，比反复压实便宜。
    if size > MAX_BYTES && compaction_due() {
        if !compact_locked() {
            // 压实失败（读不出来 / 写不回去）：这批变化先不写，交给调用方
            // 留在内存里 —— 报成功会让它以为已经落盘，然后把增量丢掉。
            return (false, false);
        }
        size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    }
    if size > HARD_MAX_BYTES {
        // 去重之后还这么大：说明这段待机时间里真有几十万个不同的文件变了，
        // 与其让读取时的逐条核对越来越慢，不如重扫一次。
        let _ = std::fs::remove_file(&path);
        crate::logln!("!! delta: still {size} bytes after compaction, discarded (index will be rebuilt)");
        return (true, true);
    }
    let open = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let Ok(mut file) = open else {
        crate::logln!("!! delta: cannot open {:?} for append", path);
        return (false, false);
    };
    let mut buf: Vec<u8> = Vec::with_capacity(64 + changes.len() * 96);
    if size == 0 {
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&VERSION.to_le_bytes());
    }
    for c in changes {
        let text = c.path.to_string_lossy();
        let bytes = text.as_bytes();
        let len = bytes.len().min(u32::MAX as usize);
        buf.push(if c.removed { 0 } else { 1 });
        // 目录标记必须写：整个目录被删掉时日志里只有它自己那一条，读回来得靠
        // 这个标记把子孙按前缀一起剔掉。
        buf.push(u8::from(c.is_dir));
        buf.extend_from_slice(&(len as u32).to_le_bytes());
        buf.extend_from_slice(&bytes[..len]);
    }
    if let Err(e) = file.write_all(&buf) {
        crate::logln!("!! delta: write failed: {e}");
        return (false, false);
    }
    (true, false)
}

/// 读出全部变更并**删掉文件**（读一次就消费掉，调用方合并进内存增量）。
///
/// 尾部半条记录直接丢弃：那是上次进程被打断时写了半截的。
pub fn take_all() -> Vec<Change> {
    let _guard = file_lock();
    let path = path();
    let Ok(mut file) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let _ = std::fs::remove_file(&path);
    // 运行期间会往盘上镜像，卸载时又整份写一遍；重放前按路径合并。
    dedupe(parse(&raw))
}

/// 距上一次压实是否已经过了 30 秒（见 `append`）。
fn compaction_due() -> bool {
    // 测试里不要这个节流：同一个进程里连着跑好几个用例，等 30 秒不现实。
    if cfg!(test) {
        return true;
    }
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Ok(mut g) = LAST.lock() else {
        return false;
    };
    let now = std::time::Instant::now();
    if let Some(t) = *g {
        if now.duration_since(t) < std::time::Duration::from_secs(30) {
            return false;
        }
    }
    *g = Some(now);
    true
}

/// 压实：按路径合并改动，重写一遍文件。
///
/// 返回 false 表示这次没压成（读不出来 / 重写失败），调用方按「这轮先不写」
/// 处理 —— 增量丢了会退化成按需重扫，不会让搜索出错。
fn compact_locked() -> bool {
    let path = path();
    let Ok(raw) = std::fs::read(&path) else {
        return false;
    };
    let before = raw.len();
    let kept = dedupe(parse(&raw));
    let mut out = Vec::with_capacity(before.min(64 * 1024));
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    for c in &kept {
        let text = c.path.to_string_lossy();
        let bytes = text.as_bytes();
        let len = bytes.len().min(u32::MAX as usize);
        out.push(if c.removed { 0 } else { 1 });
        out.push(u8::from(c.is_dir));
        out.extend_from_slice(&(len as u32).to_le_bytes());
        out.extend_from_slice(&bytes[..len]);
    }
    // 先写临时文件再改名：压到一半进程没了，原文件还在，最多丢最后一批。
    let tmp = path.with_extension("bin.tmp");
    if std::fs::write(&tmp, &out).is_err() || std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    crate::logln!(
        "delta: compacted {} -> {} change(s), {} -> {} bytes",
        before,
        kept.len(),
        before,
        out.len()
    );
    true
}

/// 倒序取每条路径的最后一次拼写和位置。回放时 `removed` 表示旧树失效，
/// 不是说路径现在一定不存在（当前类型由 stat 决定）；后来的新增不能抹掉它。
fn dedupe(changes: Vec<Change>) -> Vec<Change> {
    let mut slot: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<Change> = Vec::new();
    for c in changes.into_iter().rev() {
        let key = crate::search::index::norm_key(&c.path);
        match slot.get(&key) {
            Some(&i) => out[i].removed |= c.removed,
            None => {
                slot.insert(key, out.len());
                out.push(c);
            }
        }
    }
    out.reverse();
    out
}

/// 丢掉增量文件（索引重建之后它就没意义了）。
pub fn discard() {
    let _guard = file_lock();
    let _ = std::fs::remove_file(path());
}

/// 解析文件内容；遇到不认识的魔法 / 版本 / 半条记录就停在能读的部分。
fn parse(raw: &[u8]) -> Vec<Change> {
    if raw.len() < MAGIC.len() + 4 || &raw[..8] != MAGIC {
        return Vec::new();
    }
    let version = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    if version != VERSION {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 12usize;
    while at + REC_HEAD <= raw.len() {
        let removed = raw[at] == 0;
        let is_dir = raw[at + 1] & 1 != 0;
        let len = u32::from_le_bytes([raw[at + 2], raw[at + 3], raw[at + 4], raw[at + 5]]) as usize;
        let from = at + REC_HEAD;
        let to = from + len;
        if to > raw.len() {
            break; // 半条记录：上次写到一半被打断
        }
        let text = String::from_utf8_lossy(&raw[from..to]).into_owned();
        if !text.is_empty() {
            out.push(Change {
                path: PathBuf::from(text),
                removed,
                is_dir,
            });
        }
        at = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    // 这些测试会改进程级的缓存目录，和别的同类测试共用一把锁。
    use crate::search::index::TEST_CACHE_LOCK;

    #[test]
    fn dedupe_keeps_one_record_per_path_with_its_latest_spelling() {
        let mk = |p: &str, removed: bool| Change {
            path: std::path::PathBuf::from(p),
            removed,
            is_dir: false,
        };
        // 同一路径先建、又删、又建，大小写不同仍是同一条。
        let kept = dedupe(vec![
            mk("C:\\a\\b.txt", false),
            mk("C:\\a\\b.txt", true),
            mk("C:\\A\\B.TXT", false),
            mk("C:\\a\\c.txt", true),
        ]);
        assert_eq!(kept.len(), 2, "去重后应只剩两条: {}", kept.len());
        assert_eq!(kept[0].path, PathBuf::from(r"C:\A\B.TXT"));
        assert!(kept[0].removed, "最后的新增不能抹去旧树的失效标记");
        assert!(kept[1].removed);
    }

    #[test]
    fn dedupe_preserves_last_occurrence_order_and_tree_invalidation() {
        let change = |path: &str, removed| Change {
            path: PathBuf::from(path), removed, is_dir: false,
        };
        let kept = dedupe(vec![
            change(r"C:\tree", true),
            change(r"C:\other", false),
            change(r"C:\TREE", false),
        ]);
        assert_eq!(kept, [change(r"C:\other", false), change(r"C:\TREE", true)]);
    }

    #[test]
    fn appended_changes_survive_a_round_trip() {
        let _g = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rove-dlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::search::index::set_cache_dir_override(dir.clone());

        append(&[
            Change {
                path: PathBuf::from("C:\\a\\new.txt"),
                removed: false,
                is_dir: false,
            },
            Change {
                path: PathBuf::from("C:\\a\\gone.txt"),
                removed: true,
                is_dir: false,
            },
        ]);
        // 第二批（模拟第二次落盘）
        append(&[Change {
            path: PathBuf::from("C:\\b\\另一个.bin"),
            removed: false,
            is_dir: false,
        }]);

        let got = take_all();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].path, PathBuf::from("C:\\a\\new.txt"));
        assert!(!got[0].removed);
        assert_eq!(got[1].path, PathBuf::from("C:\\a\\gone.txt"));
        assert!(got[1].removed);
        assert_eq!(got[2].path, PathBuf::from("C:\\b\\另一个.bin"));
        // 读完即删：同一份增量不会被应用两次。
        assert!(!path().exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文件涨到阈值以上时先压实：同一批路径反复改（浏览器缓存那类）应该
    /// 缩回去，而不是一超标就整份作废、让索引重扫一遍。
    #[test]
    fn oversize_file_is_compacted_not_dropped() {
        let _g = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rove-dlog3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::search::index::set_cache_dir_override(dir.clone());

        // 同一个路径写 20 万次 → 远超 4 MiB，但去重后只剩一条。
        let mut raw = Vec::new();
        raw.extend_from_slice(MAGIC);
        raw.extend_from_slice(&VERSION.to_le_bytes());
        let text = b"C:\\cache\\same.tmp";
        for _ in 0..200_000 {
            raw.push(1);
            raw.push(0);
            raw.extend_from_slice(&(text.len() as u32).to_le_bytes());
            raw.extend_from_slice(text);
        }
        std::fs::write(path(), &raw).unwrap();
        let before = std::fs::metadata(path()).unwrap().len();
        assert!(before > MAX_BYTES);

        // 再追加一条就会触发压实。
        assert!(append(&[Change {
            path: PathBuf::from("C:\\cache\\fresh.tmp"),
            removed: false,
            is_dir: false,
        }]));
        let after = std::fs::metadata(path()).unwrap().len();
        assert!(after < before / 10, "压实后应大幅缩小: {before} -> {after}");
        // 内容仍然对得上：两条不同的路径都在。
        let got = take_all();
        assert_eq!(got.len(), 2, "压实不能丢不同的路径");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 进程被打断写了半条记录：前面的照样能读，不能整份报错。
    #[test]
    fn torn_tail_is_dropped() {
        let _g = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rove-dlog2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::search::index::set_cache_dir_override(dir.clone());

        append(&[Change {
            path: PathBuf::from("C:\\ok.txt"),
            removed: false,
            is_dir: false,
        }]);
        // 手动追加一条「长度说 100、实际只有 3 字节」的残记录。
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(path())
            .unwrap();
        f.write_all(&[1u8, 0, 100, 0, 0, 0]).unwrap();
        f.write_all(b"abc").unwrap();
        drop(f);

        let got = take_all();
        assert_eq!(got.len(), 1, "完整的第 1 条要读出来");
        assert_eq!(got[0].path, PathBuf::from("C:\\ok.txt"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
