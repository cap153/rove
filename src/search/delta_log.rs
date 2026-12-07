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
use std::path::{Path, PathBuf};

use super::watch::Change;

/// 文件头：魔数 + 版本。改格式就 +1，旧文件直接作废（重新扫一遍即可）。
const MAGIC: &[u8; 8] = b"ROVEDLT1";
const VERSION: u32 = 1;

/// 超过这个大小就整体作废，让索引整轮重建（维护它不如重扫）。
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// 记录格式：`kind(1) + is_dir(1) + len(4) + 路径字节`
const REC_HEAD: usize = 6;

fn path() -> PathBuf {
    crate::search::index::cache_path().with_file_name("index.delta.bin")
}

/// 追加一批变更。文件不存在时顺手写头。
///
/// 写盘失败只记一行日志：增量是「让结果更新鲜」的加速器，坏了就退回按需重扫，
/// 不该影响搜索本身。
pub fn append(changes: &[Change]) -> bool {
    if changes.is_empty() {
        return true;
    }
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size > MAX_BYTES {
        // 变动太多：这份增量已经比「重新扫一遍」还贵了。
        let _ = std::fs::remove_file(&path);
        crate::logln!("delta: file too large, discarded (index will be rebuilt)");
        crate::search::index::request_full_rebuild();
        return true;
    }
    let open = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path);
    let Ok(mut file) = open else {
        crate::logln!("!! delta: cannot open {:?} for append", path);
        return false;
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
        // is_dir 这里不记：读回来时反正要 stat 一次，以文件系统为准。
        buf.push(0);
        buf.extend_from_slice(&(len as u32).to_le_bytes());
        buf.extend_from_slice(&bytes[..len]);
    }
    if let Err(e) = file.write_all(&buf) {
        crate::logln!("!! delta: write failed: {e}");
        return false;
    }
    true
}

/// 读出全部变更并**删掉文件**（读一次就消费掉，调用方合并进内存增量）。
///
/// 尾部半条记录直接丢弃：那是上次进程被打断时写了半截的。
pub fn take_all() -> Vec<Change> {
    let path = path();
    let Ok(mut file) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let _ = std::fs::remove_file(&path);
    parse(&raw)
}

/// 丢掉增量文件（索引重建之后它就没意义了）。
pub fn discard() {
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
            });
        }
        at = to;
    }
    out
}

/// 这个路径是否还在（读回校验用）。
pub fn still_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    // 这些测试会改进程级的缓存目录，和别的同类测试共用一把锁。
    use crate::search::index::TEST_CACHE_LOCK;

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
            },
            Change {
                path: PathBuf::from("C:\\a\\gone.txt"),
                removed: true,
            },
        ]);
        // 第二批（模拟第二次落盘）
        append(&[Change {
            path: PathBuf::from("C:\\b\\另一个.bin"),
            removed: false,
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
