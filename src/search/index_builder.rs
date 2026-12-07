//! 流式索引写入器：扫描时边算边落盘，构建期内存不随条目数增长。
//!
//! 以前构建期把所有条目（每条带完整路径 + 两套拼音）攒在内存里，扫完才一次性
//! 压成「定长记录 + 名字池」写成 `index.bin`。条数一多内存就顶不住，只能设一个
//! 一百万条的名额，名额用完就停 —— 大盘上后面的盘、后面的大片子树压根进不了
//! 索引，而界面上一个字都不提示。现在改成：
//!
//! - 记录直接顺序写进一个临时文件（定长 20 字节一条），名字/拼音写进另一个；
//! - 扫完把两段拼成正式文件，再原子改名（读侧格式**完全不变**，旧缓存照样能用）；
//! - 构建期常驻的只有「目录 → 下标」这类小表，与文件条数无关。
//!
//! 记录的字节布局与读取端一致（见 [`super::index::View`]）：
//!
//! ```text
//! 0..4   parent   父记录下标；u32::MAX = 名字槽里装的是完整路径
//! 4..8   name     名字（或完整路径）槽偏移
//! 8..12  full     全拼槽偏移
//! 12..16 abbr     简拼槽偏移（空串 = 与全拼相同）
//! 16..18 flags    bit0 = 目录
//! 18     vol      盘符 'A'..'Z'；0 = 未知
//! 19     pad
//! ```

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;

use super::index::{cache_path, CACHE_MAGIC, CACHE_VERSION, HEADER_LEN, REC_SIZE};
use super::PinyinFields;

/// 写盘缓冲：64 KiB 与磁盘簇/系统预读匹配，连续扫描时一页一次系统调用。
const BUF_BYTES: usize = 64 * 1024;

/// 临时文件名序号：同一进程里可能前一轮还没收尾、新一轮已经开始（重建），
/// 共用同一个临时文件名会让两轮的字节**交错写进同一个文件**。
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 临时文件名前缀（清理陈货时按它认）。
const STAGE_PREFIX: &str = "index.stage.";

/// 追加式索引写入器。构造后一直 `push`，最后 [`finish`](Self::finish) 组装落盘。
///
/// 没走到 `finish` 就析构（被新一轮构建顶掉、用户取消、出错）会自动删掉两个
/// 临时文件 —— 半个索引绝不能留在缓存目录里冒充成品。
pub(crate) struct Builder {
    /// 最终缓存文件路径（临时文件与它同目录，改名才在同一个卷上）。
    target: PathBuf,
    /// 本轮的临时文件（.recs / .pool / .tmp），名字带序号、互不覆盖。
    stamp: String,
    recs: BufWriter<File>,
    pool: BufWriter<File>,
    recs_path: PathBuf,
    pool_path: PathBuf,
    /// 池子当前长度（= 下一条槽的偏移）。
    pool_off: u64,
    count: u32,
    err: Option<std::io::Error>,
    finished: bool,
}

impl Builder {
    /// 新建写入器（写到 `index.bin`）。
    pub(crate) fn create() -> std::io::Result<Self> {
        Self::create_at(cache_path())
    }

    /// 写到指定路径（测试用：不能拿真缓存文件做实验）。
    pub(crate) fn create_at(target: PathBuf) -> std::io::Result<Self> {
        let dir = target.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(&dir)?;
        }
        sweep_stale(&dir);
        let stamp = format!(
            "{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let recs_path = dir.join(format!("{STAGE_PREFIX}{stamp}.recs"));
        let pool_path = dir.join(format!("{STAGE_PREFIX}{stamp}.pool"));
        Ok(Self {
            target,
            stamp,
            recs: BufWriter::with_capacity(BUF_BYTES, File::create(&recs_path)?),
            pool: BufWriter::with_capacity(BUF_BYTES, File::create(&pool_path)?),
            recs_path,
            pool_path,
            pool_off: 0,
            count: 0,
            err: None,
            finished: false,
        })
    }

    /// 已写入的条数（多处扫描往同一个写入器里追加时要用它报进度）。
    pub(crate) fn count(&self) -> usize {
        self.count as usize
    }

    /// 写失败过（磁盘满 / 被占用）。调用方看到它变真就应停止扫描。
    pub(crate) fn errored(&self) -> bool {
        self.err.is_some()
    }

    /// 追加一条记录，返回它的下标（子条目要用它当 `parent`）。
    ///
    /// `parent` 传 [`super::index::REC_ROOT`] 表示「父目录不在索引里」，此时 `text` 必须是
    /// **完整路径**；否则 `text` 只需名字，路径由读取端沿父指针拼回来。
    pub(crate) fn push(
        &mut self,
        parent: u32,
        text: &str,
        fields: &PinyinFields,
        is_dir: bool,
        vol: u8,
    ) -> u32 {
        let id = self.count;
        if self.err.is_some() {
            return id;
        }
        let name_off = self.slot(text);
        let full_off = self.slot(&fields.full);
        let abbr_off = self.slot(&fields.abbr);
        let mut rec = [0u8; REC_SIZE];
        rec[0..4].copy_from_slice(&parent.to_le_bytes());
        rec[4..8].copy_from_slice(&name_off.to_le_bytes());
        rec[8..12].copy_from_slice(&full_off.to_le_bytes());
        rec[12..16].copy_from_slice(&abbr_off.to_le_bytes());
        rec[16..18].copy_from_slice(&(is_dir as u16).to_le_bytes());
        rec[18] = vol;
        if let Err(e) = self.recs.write_all(&rec) {
            self.err = Some(e);
            return id;
        }
        self.count = self.count.saturating_add(1);
        id
    }

    /// 往池子里放一个字符串：`u16 长度 + UTF-8`，返回偏移。
    fn slot(&mut self, text: &str) -> u32 {
        let bytes = text.as_bytes();
        // 槽长度用 u16；Windows 单个文件名/路径远达不到 64 KB，极端情况截断。
        // **必须在字符边界上截断**：截在多字节字符中间会让整个池子不再是合法
        // UTF-8，加载时被判为损坏从而每次启动都重建（真机复现过）。
        let mut len = bytes.len().min(u16::MAX as usize);
        while len > 0 && !text.is_char_boundary(len) {
            len -= 1;
        }
        let off = self.pool_off as u32;
        let head = (len as u16).to_le_bytes();
        if let Err(e) = self
            .pool
            .write_all(&head)
            .and_then(|()| self.pool.write_all(&bytes[..len]))
        {
            self.err = Some(e);
            return off;
        }
        self.pool_off += 2 + len as u64;
        off
    }

    /// 组装正式缓存文件并原子改名，返回写入的条数。
    ///
    /// 顺序：头 40 字节 → 记录区 → 字符串池。记录区和池子先在各自的临时文件里
    /// 攒着，这里顺序拷一遍 —— 比把池子留在内存里省得多，也比随机写快。
    pub(crate) fn finish(mut self) -> std::io::Result<u32> {
        if let Some(e) = self.err.take() {
            return Err(e);
        }
        self.recs.flush()?;
        self.pool.flush()?;
        let target = self.target.clone();
        let tmp_path = target
            .parent()
            .map(|d| d.join(format!("{STAGE_PREFIX}{}.tmp", self.stamp)))
            .unwrap_or_else(|| target.with_extension("bin.tmp"));
        let recs_len = self.count as u64 * REC_SIZE as u64;
        let built_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        {
            let mut out = BufWriter::with_capacity(BUF_BYTES, File::create(&tmp_path)?);
            out.write_all(&CACHE_MAGIC)?;
            out.write_all(&CACHE_VERSION.to_le_bytes())?;
            out.write_all(&self.count.to_le_bytes())?;
            out.write_all(&(REC_SIZE as u32).to_le_bytes())?;
            out.write_all(&0u32.to_le_bytes())?;
            out.write_all(&(HEADER_LEN as u64 + recs_len).to_le_bytes())?;
            out.write_all(&built_unix.to_le_bytes())?;
            copy_into(&self.recs_path, &mut out)?;
            copy_into(&self.pool_path, &mut out)?;
            out.flush()?;
        }
        // 先把新文件写扎实再改名：改名之后旧映射还在（Windows 会拒绝替换，
        // 调用方负责在此之前丢掉映射），这里只负责「要么全新、要么没有」。
        std::fs::rename(&tmp_path, &target)?;
        self.finished = true;
        let _ = std::fs::remove_file(&self.recs_path);
        let _ = std::fs::remove_file(&self.pool_path);
        Ok(self.count)
    }

    /// 放弃这一轮（被新轮次顶掉 / 出错）。
    pub(crate) fn abort(mut self) {
        self.finished = true; // 让 Drop 不必再删一遍
        let _ = std::fs::remove_file(&self.recs_path);
        let _ = std::fs::remove_file(&self.pool_path);
        if let Some(tmp) = self.target.parent() {
            let _ = std::fs::remove_file(tmp.join(format!("{STAGE_PREFIX}{}.tmp", self.stamp)));
        }
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let _ = std::fs::remove_file(&self.recs_path);
        let _ = std::fs::remove_file(&self.pool_path);
    }
}

/// 清掉很早以前遗留的临时文件（进程崩了没来得及删的那种）。
///
/// 只碰两小时以前的：同一时刻另一个写入器可能正在用新名字写，删了就出事。
fn sweep_stale(dir: &std::path::Path) {
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(2 * 60 * 60))
        .unwrap_or(std::time::UNIX_EPOCH);
    for item in items.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        // 提权子进程写的那一份也算：父进程在它写完之后被强杀，文件会一直留到
        // 下次建库（几十 MB 的白占）。新写的不会超过两小时，这里只清陈货。
        if !name.starts_with(STAGE_PREFIX) && name != "index.elevated.bin" {
            continue;
        }
        let old = item
            .metadata()
            .and_then(|m| m.modified())
            .map(|t| t < cutoff)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_file(item.path());
        }
    }
}

/// 把一个文件的内容顺序追到另一个写入器里。
fn copy_into(path: &PathBuf, out: &mut BufWriter<File>) -> std::io::Result<()> {
    let mut src = std::io::BufReader::with_capacity(BUF_BYTES, File::open(path)?);
    let mut buf = vec![0u8; BUF_BYTES];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
    }
    Ok(())
}
