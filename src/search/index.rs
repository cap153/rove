//! 全盘文件索引（Phase 5）：后台线程递归扫描固定驱动器，
//! 构建拼音预计算的内存索引；查询走 RwLock 读锁，毫秒级返回。
//!
//! 范围控制：跳过系统目录（Windows / Program Files* / $Recycle.Bin /
//! System Volume Information / AppData）避免噪声与超长扫描。
//!
//! **条目数不设上限**：构建期走流式写入（见 [`super::index_builder`]），
//! 内存只跟目录个数有关，与文件条数无关。以前那个「一百万条」的名额会让
//! 大盘后面的盘、后面的大片子树压根进不了索引，而界面上一个字都不提示。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use super::{pinyin_fields, Query};
use crate::fs::entry::is_dir_entry;

/// 内存里的一条索引记录（**测试与兜底**用；正常构建直接流式写盘，不经过它）。
///
/// 落盘形态是「父指针 + 名字池」（见 [`super::index_builder`]）：路径不再逐条存，
/// 对外查询的那一份永远是映射文件。
#[derive(serde::Serialize, serde::Deserialize)]
pub struct IndexEntry {
    pub path: PathBuf,
    pub name: String,
    pub fields: crate::search::PinyinFields,
    pub is_dir: bool,
}

/// 一条定长记录占用的字节数（布局见 [`encode`]）。
pub(crate) const REC_SIZE: usize = 20;
/// `parent` 取这个值表示「名字槽里装的是完整路径」：盘符根与孤儿条目。
pub(crate) const REC_ROOT: u32 = u32::MAX;
/// 缓存文件头长度。
pub(crate) const HEADER_LEN: usize = 40;

/// 映射好的只读索引视图。
struct View {
    map: crate::search::mapfile::Mapped,
    /// 记录区起点（字节偏移）。
    records: usize,
    /// 字符串池起点（字节偏移）。
    pool: usize,
    count: u32,
    /// 构建时刻（Unix 秒）。
    built_unix: u64,
}

impl View {
    fn bytes(&self) -> &[u8] {
        self.map.bytes()
    }

    /// 第 `i` 条记录的定长字节。
    fn rec(&self, i: u32) -> &[u8] {
        let at = self.records + i as usize * REC_SIZE;
        &self.bytes()[at..at + REC_SIZE]
    }

    /// 记录里的字符串槽：池子里的 `u16 长度 + UTF-8`。
    fn slot(&self, off: u32) -> &str {
        let at = self.pool + off as usize;
        let b = self.bytes();
        if at + 2 > b.len() {
            return "";
        }
        let len = u16::from_le_bytes([b[at], b[at + 1]]) as usize;
        let from = at + 2;
        match b.get(from..from + len) {
            // 建库写入的都是按字符边界切好的 UTF-8，这里再校验一次更稳。
            Some(bytes) => std::str::from_utf8(bytes).unwrap_or(""),
            None => "",
        }
    }

    /// 一条记录的 (父下标, 名字或完整路径)。
    fn parts(&self, i: u32) -> (u32, &str) {
        let r = self.rec(i);
        (u32_at(r, 0), self.slot(u32_at(r, 4)))
    }

    /// 根层和孤儿记录存的是完整路径，但拼音字段只对应末段。
    /// 逐字匹配、短名加分和展示必须使用同一个名字，不能把父目录也搜进来。
    fn name(&self, record: &[u8]) -> &str {
        let text = self.slot(u32_at(record, 4));
        if u32_at(record, 0) == REC_ROOT {
            text.rsplit(['\\', '/']).find(|p| !p.is_empty()).unwrap_or(text)
        } else {
            text
        }
    }

    /// 按父指针拼出完整路径。只对进入结果集的条目调用（≤ `limit` 条）。
    fn path_of(&self, mut id: u32) -> PathBuf {
        let mut parts: Vec<&str> = Vec::new();
        let mut base: Option<&str> = None;
        // 深度上限防脏数据成环。取 256：`C:\a\a\a\…` 这种极端深链仍能在
        // 260 字符的路径上限内凑满 100 多层，上限给小了会拼出**没有盘符的相对
        // 路径**（静默错数据）——所以超限时宁可不给路径。
        for _ in 0..256 {
            let (parent, text) = self.parts(id);
            if parent == REC_ROOT {
                base = Some(text);
                break;
            }
            parts.push(text);
            id = parent;
        }
        let Some(base) = base else {
            return PathBuf::new();
        };
        let mut out = String::with_capacity(base.len() + parts.iter().map(|p| p.len() + 1).sum::<usize>());
        out.push_str(base);
        for part in parts.iter().rev() {
            if !out.ends_with('\\') {
                out.push('\\');
            }
            out.push_str(part);
        }
        PathBuf::from(out)
    }
}

/// 查询期看到的一行：字段全是借用切片，零拷贝、零分配。
struct Row<'a> {
    /// 这块盘在 `GlobalIndex::views` 里的下标（`u32::MAX` = 内存条目兜底）。
    view: u32,
    id: u32,
    name: &'a str,
    full: &'a str,
    abbr: &'a str,
    is_dir: bool,
    /// 盘符 'A'..'Z'；0 = 未知。
    vol: u8,
}

/// 全局索引（后台构建，读多写少）。
#[derive(Default)]
pub struct GlobalIndex {
    /// 内存形态的条目：**只有测试和「映射失败」的兜底用**。正常构建直接
    /// 流式写盘（[`super::index_builder`]），提交后这里始终是空的。
    pub entries: Vec<IndexEntry>,
    /// 已映射的只读索引，**一块盘一份**：谁先扫完谁先能用，扫完一块盘就换
    /// 一块盘，不必等整轮扫描结束（大盘上那是几分钟）。
    views: Vec<DriveView>,
    /// 本轮允许的盘符。旧版合并缓存、待机日志和上一轮迟到的监视事件也要遵守。
    drive_scope: Option<Vec<u8>>,
    /// 本次运行期间的变更（新建 / 改名 / 删除），不落盘。
    ///
    /// Rove 关着的时候改了什么，监视看不到；那种情况由「索引过期就重扫」兜住
    /// （见 [`refresh_if_stale`]）。所以这份增量只需要覆盖「程序开着的时候」。
    delta: Delta,
    /// 索引是否已构建完成（false = 构建中 / 未加载）。
    pub ready: bool,
    /// 最近一次构建完成的时刻（用于设置页展示「上次同步」）。
    pub built_at: Option<std::time::SystemTime>,
    /// 索引占用 = 映射文件大小。真正驻留多少由系统按需分页决定（远小于此）。
    pub heap_bytes: usize,
}

/// 新增的条目 + 已删除的路径。查询时前者当成额外的行参与匹配，后者按路径过滤。
#[derive(Default)]
struct Delta {
    added: Vec<IndexEntry>,
    /// 只读基表已失效的路径（也可能已同名重建）。保留原大小写和目录标志供落盘。
    /// 监视删除事件没有类型，查基表时按路径分段核对所有祖先，不依赖目录标志。
    removed: std::collections::HashMap<String, (PathBuf, bool)>,
    /// `added` 里已有的键集合：批量新建（解压一个包）时逐条 `retain` 是 O(n²)，
    /// 这里先问一句「在不在」，绝大多数情况一次哈希就跳过。
    added_keys: std::collections::HashSet<String>,
}

/// `key` 已经规范化；只在分隔符处切片，避免把 `foo2` 当成 `foo` 的子项。
fn ancestor_keys(key: &str) -> impl Iterator<Item = &str> {
    key.match_indices('\\').map(move |(i, _)| &key[..i])
}

impl Delta {
    /// 记一条新条目（同时维护键集合，`apply_changes` 靠它做 O(1) 去重）。
    fn push(&mut self, entry: IndexEntry) {
        self.added_keys.insert(norm_key(&entry.path));
        self.added.push(entry);
    }

    fn clear(&mut self) {
        self.added.clear();
        self.removed.clear();
        self.added_keys.clear();
    }
}

/// `Row.view` 的两个哨兵值。
const VIEW_DELTA: u32 = u32::MAX - 1;
const VIEW_ENTRIES: u32 = u32::MAX;

/// 一块盘的索引视图。
struct DriveView {
    /// 盘符（`b'A'..=b'Z'`）；0 = 不知道（旧版单文件缓存，或测试）。
    vol: u8,
    view: View,
}

impl GlobalIndex {
    fn set_scope(&mut self, roots: &[PathBuf]) {
        let vols: Vec<_> = roots.iter().map(|r| drive_letter_of(r)).collect();
        let before = self.views.len();
        self.views.retain(|d| d.vol == 0 || vols.contains(&d.vol));
        if self.views.len() != before {
            self.refresh_meta();
        }
        self.drive_scope = Some(vols);
    }

    /// 条目数（映射优先，其次构建期条目）。
    pub fn len(&self) -> usize {
        let mapped = if self.views.is_empty() {
            self.entries.len()
        } else {
            self.views.iter().map(|d| d.view.count as usize).sum()
        };
        // 运行期间新增的也计入：状态栏那个数字应该跟「能搜到多少」一致。
        mapped + self.delta.added.len()
    }

    /// 重算汇总字段，并在已经有按盘索引时丢掉旧版单文件映射。
    fn refresh_meta(&mut self) {
        if self.views.iter().any(|d| d.vol != 0) {
            self.views.retain(|d| d.vol != 0);
        }
        self.heap_bytes = self.views.iter().map(|d| d.view.bytes().len()).sum();
        self.ready = !self.views.is_empty() || !self.entries.is_empty();
        // 「上次同步」取最旧的那块盘：有一块旧了就该刷新。
        self.built_at = self
            .views
            .iter()
            .filter_map(|d| {
                std::time::UNIX_EPOCH
                    .checked_add(std::time::Duration::from_secs(d.view.built_unix))
            })
            .min();
        if self.built_at.is_none() && !self.entries.is_empty() {
            self.built_at = Some(std::time::SystemTime::now());
        }
    }

    /// 遍历所有条目（映射区直接读，或退化为内存条目）。
    fn for_each_row(&self, mut f: impl FnMut(Row<'_>)) {
        for (vi, dv) in self.views.iter().enumerate() {
            let v = &dv.view;
            for i in 0..v.count {
                let r = v.rec(i);
                if dv.vol == 0 && self.drive_scope.as_ref().is_some_and(|vols| !vols.contains(&r[18])) {
                    continue;
                }
                f(Row {
                    view: vi as u32,
                    id: i,
                    name: v.name(r),
                    full: v.slot(u32_at(r, 8)),
                    abbr: v.slot(u32_at(r, 12)),
                    is_dir: u16::from_le_bytes([r[16], r[17]]) & 1 != 0,
                    vol: r[18],
                });
            }
        }
        for (i, e) in self.delta.added.iter().enumerate() {
            f(Row {
                view: VIEW_DELTA,
                id: i as u32,
                name: &e.name,
                full: &e.fields.full,
                abbr: &e.fields.abbr,
                is_dir: e.is_dir,
                vol: drive_letter_of(&e.path),
            });
        }
        if !self.views.is_empty() {
            return;
        }
        for (i, e) in self.entries.iter().enumerate() {
            f(Row {
                view: VIEW_ENTRIES,
                id: i as u32,
                name: &e.name,
                full: &e.fields.full,
                abbr: &e.fields.abbr,
                is_dir: e.is_dir,
                vol: drive_letter_of(&e.path),
            });
        }
    }

    /// 取一条命中条目的展示字段（只在收集结果时调用，条数 ≤ `limit`）。
    fn describe(&self, view: u32, id: u32) -> (String, String, String, bool) {
        if view == VIEW_DELTA {
            return match self.delta.added.get(id as usize) {
                Some(e) => (
                    e.name.clone(),
                    e.fields.full.to_string(),
                    e.fields.abbr.to_string(),
                    e.is_dir,
                ),
                None => (String::new(), String::new(), String::new(), false),
            };
        }
        if let Some(v) = self.views.get(view as usize).map(|d| &d.view) {
            let r = v.rec(id);
            return (
                v.name(r).to_string(),
                v.slot(u32_at(r, 8)).to_string(),
                v.slot(u32_at(r, 12)).to_string(),
                u16::from_le_bytes([r[16], r[17]]) & 1 != 0,
            );
        }
        match self.entries.get(id as usize) {
            Some(e) => (
                e.name.clone(),
                e.fields.full.to_string(),
                e.fields.abbr.to_string(),
                e.is_dir,
            ),
            None => (String::new(), String::new(), String::new(), false),
        }
    }

    fn path_of(&self, view: u32, id: u32) -> PathBuf {
        if view == VIEW_DELTA {
            return self
                .delta
                .added
                .get(id as usize)
                .map(|e| e.path.clone())
                .unwrap_or_default();
        }
        match self.views.get(view as usize) {
            Some(d) => d.view.path_of(id),
            None => self
                .entries
                .get(id as usize)
                .map(|e| e.path.clone())
                .unwrap_or_default(),
        }
    }

    /// 拼音/字面查询，按得分排序取前 `limit` 条，并回报未截断的命中总数。
    /// 支持盘符限定前缀（如 `c: videos`）：非目标盘一票否决；仅输入盘符时返回该盘全部条目。
    pub fn search(&self, query: &str, limit: usize) -> SearchHits {
        self.search_filtered(query, limit, false)
    }

    /// 只返回文件夹的查询（吸附窗专用）。
    ///
    /// 关键点：**过滤必须发生在截断之前**。吸附窗只列文件夹，先取前 `limit`
    /// 名再筛 `is_dir` 会让同名文件占满名额，界面表现为「输入 power 一条
    /// 文件夹都没有，输全名 powershell 才有」。
    pub fn search_dirs(&self, query: &str, limit: usize) -> SearchHits {
        self.search_filtered(query, limit, true)
    }

    fn search_filtered(&self, query: &str, limit: usize, dirs_only: bool) -> SearchHits {
        let (drive_filter, clean_query) = crate::search::parse_drive_prefix(query);
        let query = Query::new(clean_query);

        if drive_filter.is_none() && query.is_empty() {
            return SearchHits { hits: Vec::new(), total: 0 };
        }

        let want_drive = drive_filter.map(|c| c.to_ascii_uppercase() as u8);
        let mut scored: Vec<(u32, u32, u16)> = Vec::new();
        self.for_each_row(|row| {
            // 0. 只要文件夹时先筛掉文件：过滤必须在收集阶段完成（见上文）。
            if dirs_only && !row.is_dir {
                return;
            }
            // 1. 指定了盘符时，非目标盘一票否决。
            if let Some(want) = want_drive {
                if row.vol != want {
                    return;
                }
            }
            let hit = if query.is_empty() {
                Some(100u16)
            } else {
                query.score_parts_ranked(row.name, row.abbr, row.full, row.is_dir)
            };
            if let Some(score) = hit {
                scored.push((row.view, row.id, score));
            }
        });
        // 只读映射中可能还有同名旧条目。以增量为准，不能按得分去重：
        // 同名目录换成了文件时，旧目录分更高，甚至可能是「只看目录」的唯一命中。
        if !self.delta.added_keys.is_empty() || !self.delta.removed.is_empty() {
            scored.retain(|(view, id, _)| {
                if *view == VIEW_DELTA {
                    return true;
                }
                let key = norm_key(&self.path_of(*view, *id));
                !self.delta.added_keys.contains(&key)
                    && !self.delta.removed.contains_key(&key)
                    && (self.delta.removed.is_empty()
                        || !ancestor_keys(&key).any(|p| self.delta.removed.contains_key(p)))
            });
        }
        scored.sort_by(|a, b| b.2.cmp(&a.2));
        let total = scored.len();
        scored.truncate(limit);
        let hits = scored
            .into_iter()
            .map(|(view, id, score)| {
                let (name, full, abbr, is_dir) = self.describe(view, id);
                Hit {
                    path: self.path_of(view, id),
                    name,
                    fields: crate::search::PinyinFields {
                        full: full.into(),
                        abbr: abbr.into(),
                    },
                    is_dir,
                    score,
                }
            })
            .collect();
        SearchHits { hits, total }
    }
}

/// 一条命中（路径已按需拼好，拼音字段是拷贝出来的，条数 ≤ `limit`）。
pub struct Hit {
    pub path: PathBuf,
    pub name: String,
    pub fields: crate::search::PinyinFields,
    pub is_dir: bool,
    pub score: u16,
}

/// 一次全局索引查询的结果。
pub struct SearchHits {
    /// 按得分降序的前 `limit` 条命中。
    pub hits: Vec<Hit>,
    /// 命中总数（**未截断**）。`hits.len() < total` 表示结果被 `limit` 截断，
    /// 调用方应据此在状态栏提示用户。
    pub total: usize,
}

/// 路径的盘符（大写）。非盘符路径返回 0。
fn drive_letter_of(path: &Path) -> u8 {
    let s = path.to_string_lossy();
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), Some(':')) => c.to_ascii_uppercase() as u8,
        _ => 0,
    }
}

/// 共享句柄。
pub type SharedIndex = Arc<RwLock<GlobalIndex>>;

/// 索引缓存文件头魔数（8 字节，后面紧跟 4 字节小端格式版本）。
///
/// **必须有**。以前 `index.bin` 就是裸露的 bincode 数据，而 bincode 不带字段名：
/// 只要 `IndexEntry` 的布局改一次（比如去掉反向定位表），旧数据就会被按新布局
/// 「错位解析」——上一条的 `indices` 长度被当成 `is_dir`，后面的字节再被当成
/// 下一条的 Vec 长度，于是启动时试图一次性分配几个 GB，界面永远出不来
/// （真机复现过两次，日志停在 `request_listing` 之后再无输出）。
/// 带上魔数与版本号后，旧文件在读任何条目之前就被判为过期，正常走重建。
pub(crate) const CACHE_MAGIC: [u8; 8] = *b"ROVEIDX1";
/// 缓存格式版本。**`IndexEntry` 布局有任何变化都必须 +1**。
pub(crate) const CACHE_VERSION: u32 = 4;

/// 全局索引单例（首次调用初始化，后台线程异步填充）。
static INDEX: std::sync::OnceLock<SharedIndex> = std::sync::OnceLock::new();
/// 索引里是否已经有可用数据（加载完成 / 构建完成 / 明确是空范围）。
///
/// 卸载线程在落盘前就撤掉标记，后来的查询会排在 INDEX_WORK 后面重新加载。
static LOADED: AtomicBool = AtomicBool::new(false);
/// 本轮重建的附带说明，供界面在完成时补一句（目前只有「提权被拒」一种）。
///
/// 构建线程不能直接碰界面，所以只在这里留一个标记，由界面在建库结束那一拍
/// 读走（[`take_build_note`]）。
static BUILD_NOTE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(NOTE_NONE);
/// 没有附带说明。
pub const NOTE_NONE: u8 = 0;
/// 本轮本该用管理员权限读目录总表，但被拒了（或提权本身失败）。
pub const NOTE_ELEVATION_DECLINED: u8 = 1;

/// 取走本轮说明（取完即清，避免下一轮被重复提到）。
pub fn take_build_note() -> u8 {
    BUILD_NOTE.swap(NOTE_NONE, Ordering::Relaxed)
}

/// 只允许当前轮次清掉构建标记。线程未能启动时，闭包被丢弃也会走这里。
struct ClearBuilding(Arc<AtomicBool>);
impl Drop for ClearBuilding {
    fn drop(&mut self) {
        let mut cur = CURRENT_STOP.lock().unwrap_or_else(|e| e.into_inner());
        if cur.as_ref().is_some_and(|stop| Arc::ptr_eq(stop, &self.0)) {
            *cur = None;
        }
    }
}

/// 索引是否已有可用数据（见 [`LOADED`]）。
pub fn has_data() -> bool {
    LOADED.load(Ordering::Relaxed)
}

/// 是否有线程正在装载缓存（防止并发重复读盘）。
static LOADING: AtomicBool = AtomicBool::new(false);

/// 是否有构建线程正在跑。
pub fn is_building() -> bool {
    CURRENT_STOP.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// 把内存里的增量写成一条「待机增量」（让出内存前调用）。
fn flush_delta_to_disk(w: &mut GlobalIndex) {
    if w.delta.added.is_empty() && w.delta.removed.is_empty() {
        return;
    }
    let mut changes: Vec<super::usn::Change> =
        Vec::with_capacity(w.delta.added.len() + w.delta.removed.len());
    // 先写失效记录，再写当前行。只改大小写时两条的规范化键相同，日志合并会
    // 保留删除标志和最后的拼写；反过来写会在下次加载时把新名字改回旧大小写。
    for (path, is_dir) in w.delta.removed.values() {
        changes.push(super::usn::Change {
            path: path.clone(),
            removed: true,
            is_dir: *is_dir,
        });
    }
    for e in &w.delta.added {
        changes.push(super::usn::Change {
            path: e.path.clone(),
            removed: false,
            is_dir: e.is_dir,
        });
    }
    if super::delta_log::append(&changes) {
        w.delta.clear();
    } else {
        crate::logln!("!! delta: cannot write to disk, keeping it in memory");
    }
}

/// 外部（增量文件过大等）要求整轮重建。
pub fn request_full_rebuild() {
    rebuild_full();
}

/// 路径的比较键：小写、统一分隔符。Windows 路径不区分大小写，监视器报上来
/// 的大小写跟索引里记的可能不一样，不归一化就会漏删。
pub(super) fn norm_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 应用一批文件系统变更（监视线程交过来的）。
///
/// 只动增量区，不碰已映射的索引文件 —— 那份是只读的，重建时整块替换。
pub fn apply_changes(idx: &SharedIndex, changes: Vec<super::watch::Change>) {
    apply_usn_changes_on(idx, &watch_delta(changes));
}

fn watch_delta(changes: Vec<super::watch::Change>) -> Vec<super::usn::Change> {
    changes
        .into_iter()
        .map(|c| super::usn::Change {
            path: c.path,
            removed: c.removed,
            // 监视只报名字，是文件还是目录由下面的 `stat` 定。
            is_dir: false,
        })
        .collect()
}

/// 把「关着期间的变化」（从变更日志读回来的）并进内存增量。
///
/// 整目录删除只会在日志里留下目录自己那一条，所以这里额外记一个前缀：结果里
/// 属于它下面的路径一并剔掉，否则那些文件还能搜到、点了却打不开。
pub fn apply_usn_changes(changes: &[super::usn::Change]) {
    if changes.is_empty() {
        return;
    }
    let idx = shared();
    apply_usn_changes_on(&idx, changes);
}

pub(crate) fn apply_usn_changes_on(idx: &SharedIndex, changes: &[super::usn::Change]) {
    apply_usn_changes_maybe_mirror(idx, changes, true);
}

/// `mirror` = 要不要顺手往磁盘增量里补一份（从磁盘读回来的那批当然不用）。
fn apply_usn_changes_maybe_mirror(
    idx: &SharedIndex,
    changes: &[super::usn::Change],
    mirror: bool,
) {
    if changes.is_empty() {
        return;
    }
    // 同一批使用同一份配置，读盘和编译通配符都放在取索引写锁之前。
    let config = crate::config::Config::load();
    let names = DirNames::from_settings(&config.search_excluded_dir_names);
    let filter = super::filter::IndexFilter::new(&config.search_excluded_paths);
    apply_filtered_changes(idx, changes, mirror, &names, &filter);
}

fn apply_filtered_changes(
    idx: &SharedIndex,
    changes: &[super::usn::Change],
    mirror: bool,
    excluded: &DirNames,
    filter: &super::filter::IndexFilter,
) {
    let cache = cache_path();
    let Ok(mut w) = idx.write() else {
        return;
    };
    let scope = w.drive_scope.clone();
    // 监视器直接报子项，不像 walk 会先经过每层父目录。待机写盘和回放也要剪枝。
    let changes = changes.iter().filter(|c| {
        scope.as_ref().is_none_or(|vols| vols.contains(&drive_letter_of(&c.path)))
            && !cache.parent().is_some_and(|dir| c.path.starts_with(dir))
            && !c.path.ancestors().skip(1).any(|dir| {
                dir.file_name().is_some_and(|name| {
                    excluded.matches(&name.to_string_lossy()) || filter.is_skipped_dir(dir)
                })
            })
    });
    let append = || {
        let keep: Vec<_> = changes.clone().cloned().collect();
        super::delta_log::append(&keep);
    };
    // 索引让出去了（空闲 / 托盘待机）：增量直接落盘，不在内存里攒 ——
    // 用户明确不要待机时还常驻几 MB。
    if w.views.is_empty() && w.entries.is_empty() {
        // 写完再放锁。否则 load_cache 可能在「已决定写盘」和「真正追加」之间
        // 装好映射并取走日志，刚收到的变更要等下次重载才会可见。
        append();
        return;
    }
    let mut applied = 0usize;
    let mut has_removal = false;
    // 有过删除的路径即使已重建，也要核对旧的增量子项。普通文件和联接下面
    // 不可能有应保留的后代，不再对这些子路径 stat（会穿过联接）。
    let mut invalidated = std::collections::HashSet::new();
    let mut leaves = std::collections::HashSet::new();
    for c in changes.clone() {
        applied += 1;
        has_removal |= c.removed;
        let key = norm_key(&c.path);
        // 同一路径先摘掉已有的增量行（改名会先报旧名、再报新名）。
        if w.delta.added_keys.remove(&key) {
            w.delta.added.retain(|e| norm_key(&e.path) != key);
        }
        // 删除通知到达时可能已经同名重建；一次 stat 同时确定存在性和当前类型。
        let Ok(meta) = std::fs::symlink_metadata(&c.path) else {
            invalidated.insert(key.clone());
            w.delta.removed.insert(key, (c.path.clone(), c.is_dir));
            continue;
        };
        let Some(name) = c.path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let is_dir = is_dir_entry(meta.file_type());
        if c.removed {
            // 监视器只报名字，不能用新目录的类型推断旧树是否已失效。
            invalidated.insert(key.clone());
            w.delta.removed.insert(key.clone(), (c.path.clone(), c.is_dir));
        }
        if invalidated.contains(&key) {
            if !is_dir || meta.is_symlink() {
                leaves.insert(key.clone());
            } else {
                leaves.remove(&key);
            }
        }
        if is_dir {
            // 之前监视只报了名字；这次确定是目录，待机回放也要保留旧树的删除标记。
            if let Some((_, was_dir)) = w.delta.removed.get_mut(&key) {
                *was_dir = true;
            }
        }
        // 末段要等真实类型确定：.gitignore 可以是文件，报告.tmp 也可以是目录。
        let skip = if is_dir {
            excluded.matches(&name) || filter.is_skipped_dir(&c.path)
        } else {
            filter.is_skipped_file(&c.path)
        };
        if skip {
            // 同名文件换成排除目录（或反过来）后，旧基表行也不该再出现。
            w.delta.removed.insert(key, (c.path.clone(), is_dir));
            continue;
        }
        let fields = pinyin_fields(&name);
        // 同名重建只替换这一行，不撤掉旧树的删除记录；新子项走增量区。
        w.delta.push(IndexEntry {
            path: c.path.clone(),
            name,
            fields,
            is_dir,
        });
    }
    if !invalidated.is_empty() {
        // 一批只清理一次，监视器只报旧目录名、没有目录标志时同样有效。
        let delta = &mut w.delta;
        delta.added.retain(|e| {
            let key = norm_key(&e.path);
            if !ancestor_keys(&key).any(|p| invalidated.contains(p)) {
                return true;
            }
            if ancestor_keys(&key).any(|p| leaves.contains(p))
                || std::fs::symlink_metadata(&e.path).is_err_and(|err| {
                    matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
                }) {
                delta.added_keys.remove(&key);
                return false;
            }
            true
        });
    }
    if applied > 0 {
        // 节流到 2 秒一行：批量改动（解压一个包）时不要刷屏，但要看得出发生过。
        let now = std::time::Instant::now();
        let due = LOG_AT
            .lock()
            .map(|mut g| match *g {
                Some(t) if now.duration_since(t) < std::time::Duration::from_secs(2) => false,
                _ => {
                    *g = Some(now);
                    true
                }
            })
            .unwrap_or(false);
        if due {
            logln!(
                "watch: applied {applied} change(s), {} added / {} removed in the delta",
                w.delta.added.len(),
                w.delta.removed.len()
            );
        }
    }
    let too_many = w.delta.added.len() + w.delta.removed.len() > 200_000;
    if too_many {
        // 变动太频繁：整轮重建比维护这份增量更省。
        w.delta.clear();
    }
    drop(w);
    if too_many {
        logln!("watch: delta grew too large, rebuilding the index");
        rebuild_full();
        return;
    }
    // 顺手在磁盘上留一份：进程被强杀 / 崩溃时，这份增量就是唯一的记录。
    // 只新增（解压一个包）时 5 秒写一次就够；只要这一批里**有删除**就立刻写 ——
    // 丢一条「某某已删除」，那个文件就会一直留在结果里，点了还打不开。
    if mirror && applied > 0 && (has_removal || mirror_due()) {
        append();
    }
}

/// 磁盘镜像是否到期（见 `apply_usn_changes_on` 末尾）。
fn mirror_due() -> bool {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Ok(mut g) = LAST.lock() else {
        return false;
    };
    let now = std::time::Instant::now();
    if let Some(t) = *g {
        if now.duration_since(t) < std::time::Duration::from_secs(5) {
            return false;
        }
    }
    *g = Some(now);
    true
}

/// 监视缓冲区溢出：系统丢过事件，这份索引不再可信。
pub fn on_watch_overflow() {
    let Some(idx) = INDEX.get() else { return };
    if let Ok(mut w) = idx.write() {
        w.delta.clear();
    }
    logln!("watch: rebuilding because changes were dropped");
    rebuild_full();
}

/// 上一次打印「应用了多少条变更」的时刻（节流用）。
static LOG_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// 正在运行的监视（每盘一棵递归监视）。
static WATCHERS: Mutex<Option<super::watch::Watchers>> = Mutex::new(None);

/// 仅在后台启动；沿用本轮加载或构建时的盘符快照，不重新枚举驱动器。
fn start_watchers(idx: &SharedIndex, roots: Vec<PathBuf>) {
    if roots.is_empty() {
        return;
    }
    let Ok(mut slot) = WATCHERS.lock() else { return };
    if slot.is_some() {
        return;
    }
    let weak = Arc::downgrade(idx);
    let started = super::watch::start(roots, move |changes| {
        if let Some(idx) = weak.upgrade() {
            apply_changes(&idx, changes);
        }
    });
    match started {
        Some(watchers) => {
            *slot = Some(watchers);
            logln!("watch: started");
        }
        // 一块盘都监视不了：别记成「监视开着」，否则「索引过期就重扫」那条
        // 判断会一直以为变更都收进来了。
        None => logln!("watch: nothing could be watched, falling back to stale refresh"),
    }
}

/// 监视是否开着（开着就说明变更都收进来了，不必整盘重扫）。
fn watchers_active() -> bool {
    WATCHERS.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// 停止监视（索引卸载 / 重建之前）。
pub fn stop_watchers() {
    if let Ok(mut slot) = WATCHERS.lock() {
        let _ = slot.take();
    }
}

/// 「上次关闭的时刻」记在这里，用来判断**关着期间**有没有未知变化。
fn session_path() -> PathBuf {
    cache_path().with_file_name("index.session")
}

fn write_session_end() {
    let path = session_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, unix_now().to_string());
}

fn read_session_end() -> Option<u64> {
    std::fs::read_to_string(session_path())
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// 进程退出前的收尾：内存增量落盘、记下关闭时刻。
///
/// 落盘是必要的：这一轮运行期间的变化只活在内存里，不写下去下次启动就丢了
/// （丢了的后果是「刚下载的文件重启后搜不到」）。关闭时刻则用来在下次启动时
/// 判断「关着的那段时间有没有未知变化」——有就立刻补一轮，不必等过期间隔。
///
/// 只在退出时写这一次，运行期间不周期落盘（用户明确不要那种频繁写盘）。
/// 代价：进程被强杀 / 崩溃时这个时刻停留在上一次正常退出，那种情况下「关着
/// 期间的变化」只能等过期间隔到了再补 —— 属于可接受的退让。
pub fn on_app_exit() {
    let Some(idx) = INDEX.get() else {
        write_session_end();
        return;
    };
    stop_watchers();
    if let Ok(mut w) = idx.write() {
        flush_delta_to_disk(&mut w);
    }
    write_session_end();
    logln!("index: session end recorded");
}

/// 这一份缓存算不算「够新」。
///
/// 两个条件：没超过设置的间隔，**并且**是在上一次关闭之后建的 —— 关着的那段
/// 时间改了什么没人看见，用它算「新」就会出现「重启后一小时内搜不到新文件」。
fn is_fresh_enough(built_unix: u64, now_unix: u64, interval_mins: u32, closed_at: Option<u64>) -> bool {
    let within = now_unix.saturating_sub(built_unix) < interval_mins as u64 * 60;
    // 没有「上次关闭」的时刻 = 不知道中间发生了什么（首次运行、上次被强杀、
    // 崩溃）。这种情况按「不新」处理：去读一次日志很便宜，整盘重扫很贵。
    let after_close = closed_at.map(|c| built_unix >= c).unwrap_or(false);
    within && after_close
}

/// 缓存是否覆盖了所有纳管盘（纯判断，便于单元测试）。
///
/// 只「有缓存」不代表「缓存是全的」：按盘分文件之后，用户（或清理软件）删掉
/// `index.D.bin` 时，剩下的文件照样能读、时间也是新的，但 D 盘从此不在索引里。
/// 不把这种情况当成「需要重建」，那块盘就一直搜不到。
fn covers_all_roots(vols: &[u8], roots: &[PathBuf]) -> bool {
    if vols.is_empty() {
        return false;
    }
    // 旧版「全盘合一」的缓存没有盘符，当它覆盖一切（下次自然重建就换掉了）。
    if vols.contains(&0) {
        return true;
    }
    roots.iter().all(|r| {
        let vol = drive_letter_of(r);
        vol == 0 || vols.contains(&vol)
    })
}

fn cache_covers_roots(idx: &SharedIndex, roots: &[PathBuf]) -> bool {
    if roots.is_empty() {
        return true;
    }
    if let Ok(g) = idx.try_read() {
        if !g.views.is_empty() {
            let vols: Vec<u8> = g.views.iter().map(|d| d.vol).collect();
            return covers_all_roots(&vols, roots);
        }
    }
    // 还没映射进内存（刚启动就搜索）：看文件在不在，别为了一个判断把整份索引
    // 映射进来 —— 那正是「空闲时让出内存」想避免的事。
    if cache_path().exists() {
        return true; // 旧版单文件缓存
    }
    roots.iter().all(|r| {
        let vol = drive_letter_of(r);
        vol == 0 || drive_path(vol).exists()
    })
}

/// 从缓存文件头里读构建时间（不映射整个文件）。
fn header_built_unix(path: &Path) -> Option<u64> {
    use std::io::Read;
    let mut header = [0u8; HEADER_LEN];
    let mut f = std::fs::File::open(path).ok()?;
    f.read_exact(&mut header).ok()?;
    if header[..8] != CACHE_MAGIC || u32_at(&header, 8) != CACHE_VERSION {
        return None;
    }
    Some(u64_at(&header, 32))
}

/// 索引是否已经过期到值得重建（纯判断，便于单元测试）。
fn is_stale(
    ready: bool,
    built_at: Option<std::time::SystemTime>,
    minutes: u32,
    now: std::time::SystemTime,
) -> bool {
    if !ready || minutes == 0 {
        return false;
    }
    // 时间倒退（改过系统时钟）时不重建，免得每搜一次都扫一遍。
    built_at
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|elapsed| elapsed >= std::time::Duration::from_secs(minutes as u64 * 60))
}

/// 权限只随本次请求传递，不能被并发的缓存加载或后台补扫取走。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Build {
    Manual,
    Full,
    CatchUp,
    MissingDrives,
}

/// 上一次「用到才刷」的时间（见 [`refresh_if_stale`]）。
static LAST_REFRESH: std::sync::OnceLock<Mutex<Option<std::time::Instant>>> =
    std::sync::OnceLock::new();

/// 当前构建线程的停止开关（重新扫描时先置位旧线程）。
static CURRENT_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// 仅后台线程持有：加载、重建、卸载共用缓存文件，旧轮次退出后才允许下一轮接手。
static INDEX_WORK: Mutex<()> = Mutex::new(());

/// 只分配内存句柄。不能在 OnceLock 内访问磁盘：一旦 LOADED 变真，UI 就可能取句柄。
pub fn shared() -> SharedIndex {
    INDEX.get_or_init(|| Arc::new(RwLock::new(GlobalIndex::default()))).clone()
}

/// 所有盘都关掉时不读、不覆盖旧缓存，也不让旧映射继续出现在搜索结果里。
fn publish_empty_scope(idx: &SharedIndex) {
    stop_watchers();
    if let Ok(mut w) = idx.write() {
        flush_delta_to_disk(&mut w);
        *w = GlobalIndex::default();
        w.set_scope(&[]);
        w.ready = true;
        w.built_at = Some(std::time::SystemTime::now());
    }
    LOADED.store(true, Ordering::Relaxed);
    logln!("index: no drive in scope, skip cache load (0 entries)");
    notify_ready();
}

/// 按需加载：第一次真正要用索引时才把缓存读进内存（后台线程）。
///
/// 启动不再预热。全盘搜索大多不常用，而 14.8 万条的索引常驻就是三十多兆，
/// 上百万条时两百多兆 —— 用不上的人不该替它付这笔钱。什么时候要：
///
/// * 用户第一次做全盘搜索（`run_global_search`）；
/// * 吸附窗查询全盘文件夹。
///
/// 读盘期间界面照常响应，读完经 `on_index_ready` 通知，正在输入的那次全盘
/// 搜索会被自动补查一次（`refresh_after_index_ready`），用户感觉不到断档。
pub fn warm_up_async() {
    start_loading(ensure_loaded);
}

/// 卸载可能还在落盘；只让后台线程排队，轮到自己时再确认是否仍要加载。
fn start_loading(load: impl FnOnce() + Send + 'static) {
    if has_data() || is_building() || LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    let guard = ClearLoading;
    let spawned = std::thread::Builder::new()
        .name("rove-index-load".into())
        .spawn(move || {
            let _guard = guard;
            let _work = INDEX_WORK.lock().unwrap_or_else(|e| e.into_inner());
            if !has_data() && !is_building() {
                load();
            }
        });
    if let Err(e) = spawned {
        logln!("!! index: lazy load thread SPAWN FAILED: {e}");
    }
}

/// 首次加载与闲置卸载后的重载走同一条后台路径。
fn ensure_loaded() {
    let idx = shared();
    let roots = list_roots();
    if roots.is_empty() {
        publish_empty_scope(&idx);
        return;
    }
    if !load_cache(&idx, &roots) {
        spawn_builder(Build::Full, Some(roots));
        return;
    }
    notify_ready();
    start_watchers(&idx, roots.clone());
    if !cache_is_fresh(&idx) {
        spawn_builder(Build::CatchUp, Some(roots));
    } else if !cache_covers_roots(&idx, &roots) {
        spawn_builder(Build::MissingDrives, Some(roots));
    }
}

/// 磁盘缓存是否还在「空闲重扫周期」之内（周期为 0 表示永不因过期重扫）。
fn cache_is_fresh(idx: &SharedIndex) -> bool {
    let config = crate::config::Config::load();
    if config.search_idle_rescan_minutes == 0 {
        return true;
    }
    let built_unix = idx.read().ok().and_then(|g| g.built_at).and_then(|t| {
        t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
    });
    let Some(built_unix) = built_unix else {
        return false;
    };
    // 本次运行里已经追上 / 刚扫完：不必再问一次（否则同一个会话里每装回来
    // 一次就查一次日志）。
    if RECONCILED.load(Ordering::Relaxed) {
        return true;
    }
    let now = unix_now();
    let closed_at = read_session_end();
    let fresh = is_fresh_enough(built_unix, now, config.search_idle_rescan_minutes, closed_at);
    crate::logv!(
        "index: freshness built={built_unix} now={now} interval={}min closed_at={closed_at:?} -> {fresh}",
        config.search_idle_rescan_minutes
    );
    fresh
}

/// 在后台取得本轮条数，避免 UI 一时拿不到读锁就同步遍历所有缓存文件头。
fn notify_ready() {
    let count = shared().read().map(|g| g.len()).unwrap_or(0);
    let _ = slint::invoke_from_event_loop(move || {
        crate::app::on_index_ready(count);
    });
}

/// 装载线程退出时清标记。
struct ClearLoading;
impl Drop for ClearLoading {
    fn drop(&mut self) {
        LOADING.store(false, Ordering::SeqCst);
    }
}

/// 只保护时间戳和使用代号，绝不持这把锁等索引或写盘。代号能区分同一时刻的请求。
#[derive(Default)]
struct IndexUse {
    last: Option<std::time::Instant>,
    generation: u64,
}

impl IndexUse {
    fn touch(&mut self) {
        self.last = Some(std::time::Instant::now());
        self.generation = self.generation.wrapping_add(1);
    }

    /// 与 touch 互斥：新查询要么取消本次卸载，要么看到已卸载并排队重载。
    fn begin_unload(&self, generation: u64, loaded: &AtomicBool) -> bool {
        self.generation == generation && loaded.swap(false, Ordering::AcqRel)
    }
}

static INDEX_USE: Mutex<IndexUse> = Mutex::new(IndexUse { last: None, generation: 0 });

/// 记一次「索引被用过」。
pub fn touch() {
    INDEX_USE.lock().unwrap_or_else(|e| e.into_inner()).touch();
}

/// 距离上一次使用过了多久；从没被用过返回 `None`。
pub fn idle_for() -> Option<std::time::Duration> {
    INDEX_USE.lock().ok()?.last.map(|t| t.elapsed())
}

/// 把内存里的索引还给系统（磁盘缓存 `index.bin` 原样保留，下次用再读）。
///
/// 只在空闲足够久之后调用。多数人一天也用不上一次全盘搜索，而映射着的文件
/// 会让系统一直替它保留一部分页缓存。再次搜索时重新映射是瞬间完成的
/// （不解析、不复制），所以这里不需要保守。
///
/// 主线程只派工。加载或构建中让路，下一轮空闲检查再试。
pub fn unload() {
    if !has_data() || is_building() || LOADING.load(Ordering::Acquire) {
        return;
    }
    let generation = INDEX_USE.lock().unwrap_or_else(|e| e.into_inner()).generation;
    if let Err(e) = std::thread::Builder::new().name("rove-index-unload".into()).spawn(move || {
        let Ok(_work) = INDEX_WORK.try_lock() else { return };
        unload_if_idle(&shared(), generation);
    }) {
        logln!("!! index: unload thread SPAWN FAILED: {e}");
    }
}

fn unload_if_idle(idx: &SharedIndex, generation: u64) {
    let Ok(mut w) = idx.write() else {
        return;
    };
    if !w.ready || w.len() == 0 || is_building() || LOADING.load(Ordering::Acquire) {
        return;
    }
    // 等写锁期间可能已经有人开始查询。必须拿到写锁才做最终判定。
    if !INDEX_USE.lock().unwrap_or_else(|e| e.into_inner()).begin_unload(generation, &LOADED) {
        return;
    }
    let freed = w.heap_bytes;
    // 内存里的增量先落盘再清空：待机期间它不该继续占内存，但也不能丢 ——
    // 丢了就会出现「空闲五分钟后新建的文件，搜一次也搜不到」（懒加载读回的
    // 是旧索引）。监视继续开着，之后的变化直接追加到那个文件。
    flush_delta_to_disk(&mut w);
    w.views.clear();
    w.entries = Vec::new();
    w.heap_bytes = 0;
    w.ready = false;
    w.built_at = None;
    drop(w);
    logln!(
        "index: unloaded, released {:.1} MB mapping (disk cache kept)",
        freed as f64 / (1024.0 * 1024.0)
    );
}

/// 秒级时间戳（判断某块盘是不是这一轮扫的）。
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 这块盘的索引是不是「还很新」（十分钟内建过）。
///
/// 用来「只补缺的那块盘」：用户删掉 `index.D.bin` 之后，重建没必要把 C 盘也
/// 重扫一遍（大盘上那是几分钟的机械盘噪音）。
const DRIVE_FRESH_SECS: u64 = 10 * 60;

fn drive_is_recent(idx: &SharedIndex, vol: u8) -> bool {
    let fresh = |built_unix: u64| {
        std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(built_unix))
            .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(DRIVE_FRESH_SECS))
    };
    if let Ok(g) = idx.read() {
        if let Some(d) = g.views.iter().find(|d| d.vol == vol) {
            return fresh(d.view.built_unix);
        }
    }
    // 还没映射：直接读那一块盘的文件头，免得为了判断把整份索引映射进来。
    header_built_unix(&drive_path(vol)).is_some_and(fresh)
}

/// 删掉「正在构建」的临时文件（上一轮崩溃/被强杀留下的）。
///
/// 不清的话，`adopt_ready_drives` 会把上一轮的半成品当成这一轮的成绩装上去。
fn clean_stage_files() {
    super::usn::discard_all_staged_cursors();
    super::usn::discard_all_results();
    let Ok(dir) = std::fs::read_dir(
        cache_path()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default(),
    ) else {
        return;
    };
    for item in dir.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("index.") && name.ends_with(".next.bin") {
            let _ = std::fs::remove_file(item.path());
        }
    }
}

/// 扫一块盘：能读目录总表就走那条路，否则逐层遍历。返回扫到多少条。
fn build_drive(
    root: &Path,
    builder: &mut super::index_builder::Builder,
    stop: &Arc<AtomicBool>,
    filter: &super::filter::IndexFilter,
    names: &DirNames,
) -> usize {
    #[cfg(windows)]
    {
        if let Some(n) = super::mft::scan_drive_mft(root, builder, stop, filter, names) {
            return n;
        }
    }
    // 逐层遍历这条路没有日志游标：把这块盘记成「追不了」，下次启动照旧整盘扫，
    // 不会拿一个对不上的位置去读日志。
    let vol = drive_letter_of(root);
    if vol != 0 {
        super::usn::clear_cursor(vol);
        super::usn::discard_staged_cursor(vol);
    }
    walk(root, builder, stop, filter, names)
}

/// 一块盘自己的索引文件：`index.C.bin`。
///
/// 按盘拆开是为了「扫完一块盘就放出一块盘」：大盘上整轮扫描要几分钟，
/// 合成一个文件的话第一块盘扫完也搜不到任何东西。
fn drive_path(vol: u8) -> PathBuf {
    let mut path = cache_path();
    path.set_file_name(format!("index.{}.bin", (vol as char).to_ascii_uppercase()));
    path
}

/// 正在构建的那一块盘：`index.C.next.bin`。
///
/// 不直接改名覆盖旧文件：改名要求旧的**不被映射**，而保留旧索引供搜索使用
/// 正是「重建期间照常能搜」的前提。所以先写这里，最后只剩「丢这块盘的映射 →
/// 改名 → 重新映射」这几毫秒的窗口，而且只影响这一块盘。
fn drive_stage_path(vol: u8) -> PathBuf {
    let mut path = cache_path();
    path.set_file_name(format!(
        "index.{}.next.bin",
        (vol as char).to_ascii_uppercase()
    ));
    path
}

/// 索引缓存占用的字节数：所有盘的文件加在一起（旧版单文件也算）。
pub fn cache_file_size() -> Option<u64> {
    let dir = cache_path();
    let dir = dir.parent()?;
    let mut total = 0u64;
    let mut any = false;
    for item in std::fs::read_dir(dir).ok()?.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("index.") || !name.ends_with(".bin") || name.ends_with(".next.bin") {
            continue;
        }
        if let Ok(meta) = item.metadata() {
            total += meta.len();
            any = true;
        }
    }
    any.then_some(total)
}

/// 缓存目录的覆盖值（提权子进程用）。
///
/// 帮手进程由索引服务拉起（SYSTEM 身份），它眼里的 `LOCALAPPDATA` 是系统账户
/// 的目录 —— 按那个自己推的话，写出来的索引主程序一份都看不见，白扫一遍。
/// 所以发起方把缓存目录当参数交过去（见 `app::run` 里的 `--cache`）。
static CACHE_DIR_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 指定这一进程该用哪个缓存目录。
pub fn set_cache_dir_override(dir: PathBuf) {
    if let Ok(mut g) = CACHE_DIR_OVERRIDE.lock() {
        *g = Some(dir);
    }
}

/// 那些会改动「进程级缓存目录」的测试共用的锁：它们互相串行，否则一个测试
/// 把目录指到 A、另一个刚写好文件就被指到 B。
#[cfg(test)]
pub(crate) static TEST_CACHE_LOCK: Mutex<()> = Mutex::new(());

/// 在测试里卡住后台读写的第一步，不靠计时猜测磁盘有没有读完。
#[cfg(test)]
pub(crate) fn hold_cache_paths() -> impl Drop {
    CACHE_DIR_OVERRIDE.lock().unwrap()
}

/// 持久化缓存文件路径：%LOCALAPPDATA%\Rove\index.bin
pub fn cache_path() -> PathBuf {
    if let Some(dir) = CACHE_DIR_OVERRIDE.lock().ok().and_then(|g| g.clone()) {
        return dir.join("index.bin");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Rove").join("index.bin")
    } else {
        std::env::temp_dir().join("Rove").join("index.bin")
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

/// 打开并校验映射（不解析、不复制）。
///
/// 任何一项对不上（旧版本 / 半截文件 / 被别的程序改写）都返回 `None`，
/// 调用方据此重建 —— 与缓存头魔数的初衷一致。
fn open_view(path: &Path) -> Option<View> {
    let map = crate::search::mapfile::Mapped::open(path).ok().flatten()?;
    let len = map.bytes().len();
    if len < HEADER_LEN {
        logln!("index: cache too short ({len} B), rebuild");
        return None;
    }
    // 校验只在借用期内做，随后把 `map` 移进 `View`（借用结束才能 move）。
    let (count, pool, built_unix) = {
    let bytes = map.bytes();
    if bytes[..8] != CACHE_MAGIC {
        logln!("index: cache has no rove header (old format), rebuild");
        return None;
    }
    let ver = u32_at(bytes, 8);
    if ver != CACHE_VERSION {
        logln!("index: cache format v{ver} != v{CACHE_VERSION}, rebuild");
        return None;
    }
    let rec_size = u32_at(bytes, 16) as usize;
    if rec_size != REC_SIZE {
        logln!("index: cache record size {rec_size} != {REC_SIZE}, rebuild");
        return None;
    }
    let count = u32_at(bytes, 12);
    let pool = u64_at(bytes, 24) as usize;
    let records_end = HEADER_LEN.checked_add(count as usize * REC_SIZE)?;
    if pool < records_end || pool > len {
        logln!("index: cache layout invalid (pool {pool}, records end {records_end}, len {len}), rebuild");
        return None;
    }
    // 注意：**不能**把整池当成一个字符串校验 —— 池是「u16 长度 + 文本」的
    // 拼接，长度前缀本身就是任意字节，整池必然含非法 UTF-8 序列（踩过这个坑）。
    // 每个槽在读取时各自校验（见 `View::slot`）。
    (count, pool, u64_at(bytes, 32))
    };
    Some(View {
        map,
        records: HEADER_LEN,
        pool,
        count,
        built_unix,
    })
}

/// 磁盘缓存文件里的统计信息（只读文件头，不映射、不占内存）。
pub struct CacheMeta {
    /// 缓存里有多少条记录。
    pub count: usize,
    /// 上次构建的时刻（缓存头里带的 unix 秒）。
    pub built_at: Option<std::time::SystemTime>,
    /// 缓存文件大小。
    pub bytes: u64,
}

/// 读缓存文件的头，拿「有多少条 / 上次什么时候建 / 文件多大」。
///
/// 给设置页看板用：那里的数字是**展示**用的，不该为了让数字好看就把几十兆
/// 索引映射进内存（更不该因此阻止空闲释放）。文件不存在 / 版本不对 → `None`。
pub fn cache_meta() -> Option<CacheMeta> {
    use std::io::Read;
    // 一盘一份文件：条数相加、字节相加，「上次同步」取最旧的那块盘（有一块
    // 旧了就该刷新）。看板在索引没映射进内存时全靠这里，读错一项就会显示
    // 「索引未构建」——即使搜索其实能用。
    let mut meta: Option<CacheMeta> = None;
    let mut paths: Vec<PathBuf> = (b'A'..=b'Z').map(drive_path).collect();
    paths.push(cache_path()); // 旧版单文件缓存
    for path in paths {
        let Ok(size) = std::fs::metadata(&path).map(|m| m.len()) else {
            continue;
        };
        let mut header = [0u8; HEADER_LEN];
        let Ok(mut f) = std::fs::File::open(&path) else {
            continue;
        };
        if f.read_exact(&mut header).is_err() {
            continue;
        }
        let Some(part) = parse_cache_header(&header, size) else {
            continue;
        };
        meta = Some(match meta {
            None => part,
            Some(acc) => CacheMeta {
                count: acc.count + part.count,
                bytes: acc.bytes + part.bytes,
                built_at: match (acc.built_at, part.built_at) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                },
            },
        });
    }
    meta
}

/// 校验缓存头并取出统计数据（拆出来是为了能不碰磁盘做单元测试）。
fn parse_cache_header(header: &[u8], bytes: u64) -> Option<CacheMeta> {
    if header.len() < HEADER_LEN || bytes < HEADER_LEN as u64 {
        return None;
    }
    if header[..8] != CACHE_MAGIC || u32_at(header, 8) != CACHE_VERSION {
        return None;
    }
    if u32_at(header, 16) as usize != REC_SIZE {
        return None;
    }
    let count = u32_at(header, 12) as usize;
    let built_unix = u64_at(header, 32);
    let built_at = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(built_unix));
    Some(CacheMeta {
        count,
        built_at,
        bytes,
    })
}

/// 启动 / 按需加载：把磁盘缓存**映射**进来（不读进内存）。
fn load_cache(idx: &SharedIndex, roots: &[PathBuf]) -> bool {
    let mut views: Vec<DriveView> = Vec::new();
    for root in roots {
        let vol = drive_letter_of(root);
        if let Some(view) = open_view(&drive_path(vol)) {
            views.push(DriveView { vol, view });
        }
    }
    if views.is_empty() {
        // 旧版本只有 40 字节头 + 全盘合一的一个文件：照样能读，下次重建会
        // 换成按盘分文件，届时这个文件自动作废（见 `refresh_meta`）。
        if let Some(view) = open_view(&cache_path()) {
            views.push(DriveView { vol: 0, view });
        }
    }
    if views.is_empty() {
        return false;
    }
    let count: usize = views.iter().map(|d| d.view.count as usize).sum();
    let bytes: usize = views.iter().map(|d| d.view.bytes().len()).sum();
    if let Ok(mut w) = idx.write() {
        w.views = views;
        w.set_scope(roots);
        w.entries = Vec::new();
        w.refresh_meta();
    }
    // 把待机期间落盘的增量读回来（逐条校验过才收）。
    let disk = super::delta_log::take_all();
    if !disk.is_empty() {
        logln!("delta: read back {} change(s) from disk", disk.len());
        // 磁盘回放不应再向同一个增量文件追加一份。
        apply_usn_changes_maybe_mirror(idx, &disk, false);
    }
    LOADED.store(true, Ordering::Relaxed);
    logln!(
        "index: mapped {count} cached entries from {} drive file(s) ({:.1} MB, resident pages on demand)",
        count_parts(idx),
        bytes as f64 / (1024.0 * 1024.0)
    );
    true
}

/// 隔离进程里的小型真缓存；不列举物理盘、不启用监视或扫描。
#[cfg(test)]
pub(crate) fn load_test_dirs(dir: &Path, names: &[&str]) {
    let vol = drive_letter_of(dir);
    let path = drive_path(vol);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut b = super::index_builder::Builder::create_at(path).unwrap();
    for name in names {
        b.push(REC_ROOT, &dir.join(name).to_string_lossy(), &pinyin_fields(name), true, vol);
    }
    b.finish().unwrap();
    assert!(load_cache(&shared(), &[dir.to_owned()]));
}

/// 已映射的盘数（只用于日志）。
fn count_parts(idx: &SharedIndex) -> usize {
    idx.read().map(|g| g.views.len()).unwrap_or(0)
}

/// 把某块盘扫好的文件换上去并重新映射，返回装好后的条数。
///
/// 只动这一块盘的映射：别的盘照常服务，所以「扫完一块盘就用一块盘」成立。
fn publish_drive(idx: &SharedIndex, vol: u8) -> Option<usize> {
    let staged = drive_stage_path(vol);
    // 先校验：读不出来就什么都不动，这块盘的旧索引保持原样。
    let count = match open_view(&staged) {
        Some(v) => {
            let c = v.count;
            drop(v);
            c
        }
        None => {
            logln!("!! index: staged file for {} is unreadable, keep the current one", (vol as char));
            let _ = std::fs::remove_file(&staged);
            return None;
        }
    };
    if let Some(dir) = cache_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(mut w) = idx.write() else {
        return None;
    };
    // 丢掉这块盘的旧映射（改名要求目标不被映射），其它盘不受影响。
    w.views.retain(|d| d.vol != vol);
    let swapped = install_staged(&staged, &drive_path(vol));
    if let Some(view) = open_view(&drive_path(vol)) {
        w.views.push(DriveView { vol, view });
    }
    w.refresh_meta();
    let mapped = w.heap_bytes;
    drop(w);
    // 按盘文件已经就位，旧版「全盘合一」的缓存可以退休了（`refresh_meta`
    // 已经丢掉了对它的映射，这里才删得掉）。
    let _ = std::fs::remove_file(cache_path());
    if !swapped {
        logln!("index: previous cache for {} is still in use", (vol as char));
        return None;
    }
    super::usn::promote_staged_cursor(vol);
    logln!(
        "index: installed {} for {} entries ({mapped:.1} MB total mapped)",
        count,
        (vol as char),
        mapped = mapped as f64 / (1024.0 * 1024.0)
    );
    Some(count as usize)
}

/// adopt_ready_drives：提权子进程边扫边把每块盘的文件写到缓存目录，父进程
/// 一发现就装上去 —— 于是「第一块盘扫完就能搜到这块盘」在提权那条路上也成立。
///
/// 只认这一轮实际装上的盘，不能用秒级时间戳判断（连续改设置时会命中上轮缓存）。
fn adopt_ready_drives(idx: &SharedIndex, roots: &[PathBuf], installed: &mut Vec<u8>, stop: &AtomicBool) {
    for root in roots {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let vol = drive_letter_of(root);
        if !installed.contains(&vol) && drive_stage_path(vol).exists() && publish_drive(idx, vol).is_some() {
            installed.push(vol);
        }
    }
}

/// 索引比 `minutes` 分钟旧，就在后台补一轮。
///
/// 触发点只有「用户真的在搜」：没人搜就不该让硬盘转起来 —— 机械盘上整盘扫描
/// 是实打实的噪音（有人就是因为这个把索引关掉的）。同一时间只允许一轮，两次
/// 之间至少隔一分钟，免得连续输入时排队扫好几次。
pub fn refresh_if_stale(minutes: u32) {
    if minutes == 0 || is_building() || LOADING.load(Ordering::Acquire) {
        return;
    }
    let Some(idx) = try_shared() else {
        return;
    };
    let stale = idx
        .try_read()
        .ok()
        .is_some_and(|g| is_stale(g.ready, g.built_at, minutes, std::time::SystemTime::now()));
    if !stale {
        return;
    }
    let slot = LAST_REFRESH.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        let now = std::time::Instant::now();
        if g.is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(60)) {
            return;
        }
        *g = Some(now);
    }
    // 正在打开监视句柄时连 WATCHERS 锁也可能等很久；UI 只做上面的内存判断。
    if let Err(e) = std::thread::Builder::new().name("rove-index-check".into()).spawn(move || {
        let roots = list_roots();
        if roots.is_empty() || !has_data() || (watchers_active() && cache_covers_roots(&idx, &roots)) {
            return;
        }
        logln!("index: stale (>{minutes} min), refreshing in the background");
        spawn_builder(Build::CatchUp, Some(roots));
    }) {
        logln!("!! index: stale check thread SPAWN FAILED: {e}");
    }
}

/// 校验一份扫好的缓存文件，原子放到正式位置。
///
/// 拆出来是为了能不碰真实缓存做单元测试：`rename` 失败 / 文件不可读这两种
/// 情况在真机上不好构造，但它们正是「索引一夜之间变空」的来源。
fn install_staged(staging: &Path, target: &Path) -> bool {
    let Some(view) = open_view(staging) else {
        logln!("!! index: staged file is unreadable, ignored");
        let _ = std::fs::remove_file(staging);
        return false;
    };
    drop(view);
    if let Some(dir) = target.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::rename(staging, target) {
        Ok(()) => true,
        Err(e) => {
            logln!("!! index: cannot move staged file into place: {e}");
            let _ = std::fs::remove_file(staging);
            false
        }
    }
}

/// 提权子进程的入口：只建索引、写文件、退出。
///
/// 界面、单实例管道、托盘一概不碰（见 `app::run` 里的分叉位置）。只用
/// 磁盘目录总表，不走目录递归 —— 提权就是为了这一步，退回递归没有意义。
///
/// **一块盘写一个文件**（`index.C.next.bin`），写完就落在那儿：父进程一边等
/// 一边往正式位置搬，所以第一块盘扫完的第一秒就能搜到东西。
///
/// 退出码：0 至少建成一块盘；1 写文件失败；3 一块盘都读不到（没提权 / 不是 NTFS）。
pub fn build_headless(full: bool) -> i32 {
    let config = crate::config::Config::load();
    let filter = super::filter::IndexFilter::new(&config.search_excluded_paths);
    let names = DirNames::from_config();
    let roots = crate::search::index::list_roots();
    clean_stage_files();
    let stop = Arc::new(AtomicBool::new(false));
    let mut done = 0usize;
    for root in &roots {
        let vol = drive_letter_of(root);
        // 只补缺的盘时，最近十分钟内建过的盘直接跳过（父进程会沿用那份文件）。
        if !full && header_built_unix(&drive_path(vol)).is_some_and(|built| {
            std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_secs(built))
                .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age < std::time::Duration::from_secs(DRIVE_FRESH_SECS))
        }) {
            logln!("mft-child: {} is recent, skip", (vol as char));
            continue;
        }
        let mut builder = match super::index_builder::Builder::create_at(drive_stage_path(vol)) {
            Ok(b) => b,
            Err(e) => {
                logln!("!! mft-child: cannot create output file: {e}");
                return 1;
            }
        };
        let n = build_drive(root, &mut builder, &stop, &filter, &names);
        if n == 0 {
            logln!("mft-child: {} has nothing for the file table, fall back to the walk", (vol as char));
            let _ = builder.abort();
            let mut builder = match super::index_builder::Builder::create_at(drive_stage_path(vol)) {
                Ok(b) => b,
                Err(e) => {
                    logln!("!! mft-child: cannot create output file: {e}");
                    return 1;
                }
            };
            let walked = walk(root, &mut builder, &stop, &filter, &names);
            if walked == 0 {
                logln!("mft-child: {} -> nothing usable", (vol as char));
                builder.abort();
                continue;
            }
            match builder.finish() {
                Ok(written) => {
                    logln!("mft-child: {} -> {written} entries (walked)", (vol as char));
                    done += 1;
                }
                Err(e) => {
                    logln!("!! mft-child: cannot write index: {e}");
                    return 1;
                }
            }
            continue;
        }
        match builder.finish() {
            Ok(written) => {
                logln!("mft-child: {} -> {written} entries", (vol as char));
                done += 1;
            }
            Err(e) => {
                logln!("!! mft-child: cannot write index: {e}");
                return 1;
            }
        }
    }
    if done == 0 {
        logln!("mft-child: no volume could be read (needs elevation / NTFS)");
        return 3;
    }
    0
}

/// 已初始化的索引句柄；尚未初始化时返回 `None`（**不会**触发构建）。
///
/// 供 UI 轮询「索引是否就绪」：不能为了显示一个状态提示就把整个
/// 全盘扫描拉起来，那会让从不搜索的用户也白白扫一遍盘。
pub fn try_shared() -> Option<SharedIndex> {
    INDEX.get().cloned()
}

/// 用户点出来的全量重建（设置页「重新扫描驱动器」、改排除规则）。
///
/// 与自动路径的区别只有一条：这一轮允许为权限弹框。装了索引服务时两条路都不弹。
pub fn rebuild_user() {
    spawn_builder(Build::Manual, None);
}

/// 监视丢失事件或增量过大，需要全量重扫，但不允许主动弹权限框。
fn rebuild_full() {
    spawn_builder(Build::Full, None);
}

/// 这一轮有没有成功追上（追上了就不必再动索引文件）。
fn try_catch_up(roots: &[PathBuf], stop: &AtomicBool) -> bool {
    if !super::usn::has_cursors(roots) {
        logln!("usn: no saved position yet, rebuilding instead");
        return false;
    }
    // 设置里那个开关是「允许为建索引申请一次管理员权限」的总开关。关掉它就
    // 意味着用户不想再看到 UAC —— 读日志同样要提权，这里必须一起让路，
    // 否则关掉开关之后每次启动仍然弹一次框。
    let config = crate::config::Config::load();
    if !config.search_mft_elevated {
        logln!("usn: MFT/elevation switch is off, rebuilding instead");
        return false;
    }
    // 装了服务就不需要再申请权限，「这次运行里被拒过」也不该拦住它。
    if !super::service::is_installed() && !super::elevated::should_try() {
        logln!("usn: cannot elevate, rebuilding instead");
        return false;
    }
    // 有一块盘没游标（非 NTFS、上次走的是逐层遍历）：日志只能补一部分，
    // 剩下那块的变化没人管 —— 这种情况整体重扫，别留半新半旧的索引。
    //
    // 例外：缓存里本来就是空的那块盘（新建的空卷）。它没有游标是正常的，
    // 如果也要求重扫，「空盘 → 重扫 → 还是空 → 还是没有游标」会变成每次
    // 启动都整盘扫一遍。
    let missing: Vec<char> = roots
        .iter()
        .filter_map(|r| {
            let v = drive_letter_of(r);
            if v == 0 || super::usn::read_cursor(v).is_some() {
                return None;
            }
            let empty = open_view(&drive_path(v))
                .map(|view| view.count == 0)
                .unwrap_or(false);
            (!empty).then_some(v as char)
        })
        .collect();
    if !missing.is_empty() {
        logln!("usn: no saved position for {missing:?}, rebuilding instead");
        return false;
    }
    // 子进程只写结果文件，这里等它退出后再统一收。
    let _ = super::elevated::catch_up(stop, false);
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    let outcome = super::usn::collect();
    if !outcome.any {
        logln!("usn: catch-up produced nothing, rebuilding instead");
        return false;
    }
    // 每块盘都得有交代：子进程被取消 / 半途死掉时只写回了一部分结果，剩下那些
    // 盘的变化没人补，这时把整轮当成功就等于给它们盖上「已是最新」的章。
    let uncovered: Vec<char> = roots
        .iter()
        .filter_map(|r| {
            let v = drive_letter_of(r);
            (v != 0 && !outcome.resumed.iter().any(|(rv, _, _)| *rv == v)).then_some(v as char)
        })
        .collect();
    if !uncovered.is_empty() {
        logln!("usn: no result for {uncovered:?}, rebuilding instead");
        return false;
    }
    for (vol, cursor, count) in &outcome.resumed {
        super::usn::write_cursor(*vol, *cursor);
        logln!("usn: {} caught up {count} change(s)", *vol as char);
    }
    if !outcome.lost.is_empty() {
        let list: String = outcome
            .lost
            .iter()
            .map(|v| format!("{} ", *v as char))
            .collect();
        logln!("usn: drive(s) {list}out of reach, rebuilding instead");
        return false;
    }
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    mark_caught_up();
    LOADED.store(true, Ordering::Relaxed);
    logln!(
        "usn: index brought up to date from the change journal ({} drive(s))",
        outcome.resumed.len()
    );
    true
}

/// 本次运行里「已经确认过索引是最新的」（日志追上了 / 刚整盘扫完）。
///
/// **只在内存里记**：写成文件的话，下次启动一读就为真，关着期间的变化反而
/// 永远追不上 —— 那正是我们要修的问题。
static RECONCILED: AtomicBool = AtomicBool::new(false);

fn mark_caught_up() {
    RECONCILED.store(true, Ordering::Relaxed);
}

fn spawn_builder(mode: Build, roots: Option<Vec<PathBuf>>) {
    let idx = shared();
    let stop_thread = Arc::new(AtomicBool::new(false));
    {
        let mut cur = CURRENT_STOP.lock().unwrap_or_else(|e| e.into_inner());
        // 自动补查不能打断已经开始的手动重建。
        if mode != Build::Manual && cur.is_some() {
            return;
        }
        if let Some(old) = cur.replace(stop_thread.clone()) {
            old.store(true, Ordering::Relaxed);
        }
    }
    let ticket = ClearBuilding(stop_thread.clone());
    let full_build = mode != Build::MissingDrives;
    let prompt_ok = mode == Build::Manual;
    std::thread::Builder::new()
        .name("rove-indexer".into())
        .spawn(move || {
            let _work = INDEX_WORK.lock().unwrap_or_else(|e| e.into_inner());
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            let roots = roots.unwrap_or_else(list_roots);
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            BUILD_NOTE.store(NOTE_NONE, Ordering::Relaxed);
            if roots.is_empty() {
                drop(ticket);
                publish_empty_scope(&idx);
                return;
            }
            if matches!(mode, Build::Manual | Build::Full) {
                // 首次操作就是手动重建时也保留旧结果，直到各盘新映射就位。
                if prompt_ok && !has_data() && load_cache(&idx, &roots) {
                    notify_ready();
                }
                stop_watchers();
                super::delta_log::discard();
                if let Ok(mut w) = idx.write() {
                    w.set_scope(&roots);
                    w.delta.clear();
                }
            }
            // 关着期间的变化：先按日志补齐。追上了这一步就把整轮扫描省掉。
            if mode == Build::CatchUp && try_catch_up(&roots, &stop_thread) {
                drop(ticket);
                notify_ready();
                start_watchers(&idx, roots);
                return;
            }
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            let config = crate::config::Config::load();
            let filter = std::sync::Arc::new(super::filter::IndexFilter::new(&config.search_excluded_paths));
            let names = DirNames::from_settings(&config.search_excluded_dir_names);
            // 上一轮留下的半成品（子进程被强杀、进程崩溃）先清掉，免得被当成
            // 「这一轮已经扫好的盘」直接装上去。
            clean_stage_files();
            let mut installed = Vec::new();

            // 第一步：请一个**提权的短命子进程**去读磁盘目录总表。它一边扫一边
            // 把每块盘写成自己的文件，这里边等边装 —— 子进程还没退出，第一块盘
            // 就已经能搜到了。主程序全程普通权限，拖放与右键菜单不受影响。
            if config.search_mft_elevated && super::elevated::should_try() {
                let t0 = std::time::Instant::now();
                let adopted = super::elevated::build_elevated(&stop_thread, full_build, prompt_ok, || {
                    adopt_ready_drives(&idx, &roots, &mut installed, &stop_thread);
                });
                // 子进程退出前最后一块盘可能刚写完，这里再收一次。
                adopt_ready_drives(&idx, &roots, &mut installed, &stop_thread);
                if stop_thread.load(Ordering::Relaxed) {
                    logln!("index: build superseded, drop elevated result");
                    clean_stage_files();
                    return;
                }
                let elevated_ok = !installed.is_empty();
                logln!(
                    "index: elevated MFT build finished in {:.1}s (usable={elevated_ok}, exited_ok={})",
                    t0.elapsed().as_secs_f64(),
                    adopted.is_some()
                );
                if !elevated_ok {
                    // 界面上要说一句，否则用户以为「这个开关没生效」。
                    BUILD_NOTE.store(NOTE_ELEVATION_DECLINED, Ordering::Relaxed);
                    // 只在真的问过用户、被拒的情况下才记一笔；后台那一轮根本没弹框，
                    // 记成「失败」会把之后手动重建的提权也一起堵掉。
                    if prompt_ok {
                        super::elevated::note_failure();
                    }
                    logln!("index: no elevated build (declined / unavailable), building inside the app");
                }
            }

            // 第二步：把提权那条路没覆盖到的盘自己扫一遍。逐盘判定、逐盘发布，
            // 所以「一开始只有 C 盘能搜、几秒后 D 盘也进来了」是正常过程。
            for root in &roots {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                let vol = drive_letter_of(root);
                if installed.contains(&vol) {
                    logln!("index: {} already fresh from the elevated build, skip", (vol as char));
                    continue;
                }
                // 已经是这一轮（或十分钟内）建好的盘不再重扫：删了一块盘的缓存
                // 不该变成「整机全量重扫一次」。
                if vol != 0 && !full_build && drive_is_recent(&idx, vol) {
                    logln!("index: {} is recent, skip rescan", (vol as char));
                    continue;
                }
                let target = drive_stage_path(vol);
                let mut builder = match super::index_builder::Builder::create_at(target) {
                    Ok(b) => b,
                    Err(e) => {
                        logln!("!! index: cannot create staging file for {}: {e}", (vol as char));
                        continue;
                    }
                };
                let t0 = std::time::Instant::now();
                let n = build_drive(root, &mut builder, &stop_thread, &filter, &names);
                if stop_thread.load(Ordering::Relaxed) {
                    builder.abort();
                    return;
                }
                if builder.errored() {
                    logln!("!! index: staging write failed for {} (disk full?), keep the previous one", (vol as char));
                    builder.abort();
                    continue;
                }
                match builder.finish() {
                    Ok(written) => {
                        logln!(
                            "index: {} -> {written} entries in {:.1}s ({n} walked)",
                            (vol as char),
                            t0.elapsed().as_secs_f64()
                        );
                        publish_drive(&idx, vol);
                    }
                    Err(e) => logln!("!! index: cannot save index for {}: {e}", (vol as char)),
                }
            }
            // 这一轮已经被新的一轮取代（改设置 / 手动重扫）：什么都不动 ——
            // 连 `clean_stage_files` 都不能做，那会把新一轮正在写的临时文件删掉。
            if stop_thread.load(Ordering::Relaxed) {
                logln!("index: build superseded, drop the rest");
                return;
            }
            clean_stage_files();

            // 汇总：只要至少一块盘可用就算成功；失败的盘保留上一版结果，
            // 绝不提交一个空索引（那会让之后每次搜索都返回 0 条）。
            let (have_view, mapped, final_count) = match idx.read() {
                Ok(g) => (g.ready, g.heap_bytes, g.len()),
                Err(_) => (false, 0, 0),
            };
            if !have_view {
                logln!("!! index: no usable cache, index left unready");
                return;
            }
            LOADED.store(true, Ordering::Relaxed);
            // 刚扫完的一整份就是最新的：记下「已对过账」，本次运行里再装回来
            // 不必再追一次日志。
            mark_caught_up();
            logln!(
                "global index built and committed: {} entries ({:.1} MB)",
                final_count,
                mapped as f64 / (1024.0 * 1024.0)
            );
            // 先撤掉构建标记再通知，避免 UI 已收到通知却仍判定为「正在扫描」。
            drop(ticket);
            notify_ready();
            start_watchers(&idx, roots);
        })
        .map_err(|e| {
            logln!("!! index: builder thread SPAWN FAILED: {e}");
        })
        .ok();
}

/// 是否系统盘（Windows 所在盘）。取 `%SystemDrive%`，缺省 `C:`。
fn is_system_drive(root: &Path) -> bool {
    let sys = std::env::var("SystemDrive")
        .or_else(|_| std::env::var("SYSTEMDRIVE"))
        .unwrap_or_else(|_| "C:".to_string());
    // 归一化：去尾部斜杠 + 统一大写，避免 "C:\" vs "c:" 误判。
    let norm = |s: &str| s.trim_end_matches(['\\', '/']).to_ascii_uppercase();
    norm(&root.to_string_lossy()) == norm(&sys)
}

/// 枚举固定驱动器根目录。
///
/// 顺序：**非系统盘优先，系统盘（C:）排最后**。索引有总量上限，若先扫 C 盘，
/// 海量系统文件会在触及上限前挤占掉全部名额，导致数据盘根本无法入库。
pub(crate) fn list_roots() -> Vec<PathBuf> {
    let excluded = crate::config::Config::load().search_excluded_drives;
    let drives: Vec<PathBuf> = crate::fs::list_drives()
        .into_iter()
        .filter(|d| matches!(d.drive_type, crate::fs::drives::DriveType::Fixed))
        .filter(|d| {
            !excluded
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&d.letter.to_string()))
        })
        .map(|d| PathBuf::from(format!("{}:\\", d.letter)))
        .collect();
    // 稳定分区：数据盘保持原相对顺序沉在前面，系统盘移到末尾。
    let (system, data): (Vec<PathBuf>, Vec<PathBuf>) =
        drives.into_iter().partition(|p| is_system_drive(p));
    data.into_iter().chain(system).collect()
}

/// 默认跳过的目录名（小写）。**只是默认值**，用户可以在「搜索与索引 → 目录名排除」
/// 里增删 —— 写死在内置名单里意味着用户永远搜不到这些目录下的东西，而界面
/// 上一个字都不提。
pub const DEFAULT_EXCLUDED_DIR_NAMES: &[&str] = &[
    // 系统目录
    "windows",
    "program files",
    "program files (x86)",
    "$recycle.bin",
    "system volume information",
    "appdata",
    // 构建产物 / 依赖目录
    "node_modules",
    "target",
    "my_program",
];

/// 默认名单的 `Vec` 形式（配置初始化用）。
pub fn default_excluded_dir_names() -> Vec<String> {
    DEFAULT_EXCLUDED_DIR_NAMES.iter().map(|s| (*s).to_string()).collect()
}

/// 目录名剪枝规则的一次快照。
///
/// 每轮建库取一次配置就定下来了，热路径上只有名字比较 —— 百万级条目上
/// 不做任何分配、不读配置、不加锁。
pub(crate) struct DirNames {
    names: Vec<String>,
}

impl DirNames {
    pub(crate) fn from_config() -> Self {
        Self::from_settings(&crate::config::Config::load().search_excluded_dir_names)
    }

    fn from_settings(names: &[String]) -> Self {
        let mut names: Vec<String> = names
            .iter()
            .map(|n| n.trim().trim_matches(['\\', '/']).to_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        names.sort();
        names.dedup();
        Self { names }
    }

    /// 只用来做单元测试与「这条目录名会不会被跳过」的判定。
    #[cfg(test)]
    pub(crate) fn from_names(names: &[&str]) -> Self {
        let mut names: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        names.sort();
        names.dedup();
        Self { names }
    }

    /// 这个目录名要不要跳过（大小写不敏感）。
    ///
    /// 用 `eq_ignore_ascii_case` 原地比较，**不做 `to_lowercase()` 堆分配**：
    /// 索引构建时每个目录条目都会调一次（百万级），分配累积起来相当可观。
    /// `eq_ignore_ascii_case` 内部先比长度再逐字节比，多数候选一次长度比较即淘汰。
    pub(crate) fn matches(&self, name: &str) -> bool {
        // 以 '.' 开头的目录**一律**当噪声：开发工具缓存（.cargo / .rustup / .npm /
        // .deno / .cache / .local / .codebuddy…）与版本库元数据（.git/.hg/.svn）全落在
        // 这一类，逐个维护名单既维护不完，也总会漏。用户真要看这些目录，直接进目录
        // 看或者用当前目录的筛选就行 —— 受影响的只有「全盘索引搜得到搜不到」。
        // 点开头的**文件**不受影响（剪枝只看目录名）。
        if name.starts_with('.') {
            return true;
        }
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }
}

/// 归一化用户排除路径：去尾部斜杠、统一小写，便于大小写不敏感前缀比对。
///
/// 在构建开始时算一次，后续 `walk` / MFT 每条目只做纯字符串比较，
/// 避免百万级条目反复 `to_lowercase()` 用户配置。
/// 递归扫描一棵子树，条目直接写进流式写入器；返回新增条目数。
///
/// 剪枝：隐藏目录、系统噪声目录（`is_skipped`）与用户/内置过滤规则
/// （`filter` 已预编译为 GlobSet）命中的子树一律跳过；文件额外按默认
/// 垃圾后缀与通配符拦截。
///
/// **显式栈 + 父下标下行**：每个目录展开时就知道自己在索引里的下标，
/// 子条目直接引用它 —— 不必先攒齐所有路径再回头查父目录是谁（那正是
/// 以前要把整份索引放内存里的原因）。
fn walk(
    root: &Path,
    builder: &mut super::index_builder::Builder,
    stop: &Arc<AtomicBool>,
    filter: &super::filter::IndexFilter,
    names: &DirNames,
) -> usize {
    let vol = drive_letter_of(root);
    // (目录全路径, 该目录的记录下标)。盘符根自己不进索引，所以顶层条目的
    // 父下标是 REC_ROOT —— 它们的名字槽里装完整路径，与旧实现一致。
    let mut stack: Vec<(PathBuf, u32)> = vec![(root.to_path_buf(), REC_ROOT)];
    let mut added = 0usize;
    let mut since_breath = 0usize;
    while let Some((dir, parent)) = stack.pop() {
        if stop.load(Ordering::Relaxed) || builder.errored() {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if stop.load(Ordering::Relaxed) || builder.errored() {
                return added;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let is_dir = is_dir_entry(ft);
            if is_dir {
                if names.matches(&name) || filter.is_skipped_dir(&path) {
                    continue;
                }
            } else if filter.is_skipped_file(&path) {
                // 文件按默认垃圾后缀 + 用户通配符拦截。
                continue;
            }
            let fields = pinyin_fields(&name);
            // 父目录在索引里只存名字；顶层（父目录没进索引）存完整路径。
            let text = if parent == REC_ROOT {
                path.to_string_lossy()
            } else {
                std::borrow::Cow::Borrowed(name.as_str())
            };
            let id = builder.push(parent, &text, &fields, is_dir, vol);
            added += 1;
            // 目录链接本身进索引，不沿着它重复索引整棵子树。
            if ft.is_dir() {
                stack.push((path, id));
            }
            // 每两千条让一次 CPU：扫描线程不该把界面线程挤掉（真机在机械盘上
            // 依然要边扫边响应点击）。
            since_breath += 1;
            if since_breath >= 2000 {
                since_breath = 0;
                std::thread::yield_now();
            }
        }
    }
    added
}

// logln 由 crate 根导出。
use crate::logln;

// ---------------------------------------------------------------------------
// 深度搜索(文件夹视图):在当前目录子树中递归查找匹配项。
// ---------------------------------------------------------------------------

/// 深度搜索单条结果:条目 + 预计算拼音(UI 端高亮复用,避免二次计算)。
pub struct DeepItem {
    pub entry: crate::fs::FileEntry,
    pub fields: crate::search::PinyinFields,
}

/// 一次回传给 UI 的条数。
///
/// 注意：这**不是**「往下滚一页再来 300 条」的分页，后台线程会一批接一批地
/// 一直送到 `is_done()`（上限或扫完）为止。分这么多批只为了两件事：
/// 第一批几百毫秒内就能上屏、且每批之间让 UI 线程喘口气（反思：以前注释
/// 写「滚到底再放出 300 条」，跟实际行为不符，读者会以为结果能无限续下去）。
pub const DEEP_BATCH: usize = 300;
/// 单批最多扫多少个条目：保证第一批够快、按键盘时不断流。
const DEEP_BATCH_SCAN: usize = 20_000;

/// 一批最多干这么久。**这不是性能调优，是响应性问题**：网络盘 / 机械盘上
/// 光是 `read_dir` 翻两万个条目就可能要几十秒，期间工作线程不回到主循环，
/// 新请求（用户接着打下一个字）和取消都排不上队 —— 真机表现是输入框已经
/// 写着 `ziyan`，列表却停在上一轮的结果上二十多秒不动。
///
/// 切成 60ms 一片之后，无论盘多慢，工作线程至少每 60ms 回一次主循环，
/// 请求最多晚 60ms 被接手，进度也每 60ms 刷新一次。
const DEEP_SLICE: std::time::Duration = std::time::Duration::from_millis(60);
/// 一个查询累计最多扫多少条目（在大盘根目录上搜索不至于跑十几分钟）。
const DEEP_MAX_ENTRIES: usize = 500_000;
/// 「低档命中」的配额：子串/简拼/全拼这些只是**沾边**的结果，
/// 一千条足够翻了（Pulse 的全局搜索干脆只给 200 条）。
///
/// 高档命中（整串相等 / 名字以查询开头）**不占这个配额**：用户按前缀搜自己
/// 命名的一批视频，那是「把这一堆找齐」的正经用法，不该被当成噪音掐掉。
pub const DEEP_MAX_RESULTS: usize = 1_000;
/// 绝对上限（高档命中也算）：防的是搜单个 `a` 时整棵树几乎全命中、把内存
/// 和列表重建拖垮。1 万条已经远超一次能处理的量。
pub const DEEP_MAX_TOTAL: usize = 10_000;
/// 递归深度上限（防 junction / 挂载点绕成环）。
const DEEP_MAX_DEPTH: usize = 16;

/// 可中断、可续跑的深度搜索（文件夹视图的子树递归）。
///
/// 以前是全有全无：一次走完（超过 20k 条目或攒到 300 条就停），一趟就完。
/// 现在拆成状态机：队列里存**待扫描的目录**，每调一次 `next_batch` 就往前推
/// 一批，扫完（或到上限）才 `done`。这样批次之间可以中断——用户改词时不
/// 必等整棵树扫完，旧扫描直接丢掉。
///
/// 遍历用**深度优先**（后进先出）：名字在很深的子目录里（`合集\2024\03\bengugu`）
/// 也只要扫过同一条路径上的几层就能碰到，不会被同一层里的大目录挡在后面。
/// 顺序本身不影响排序 —— 结果按得分重排，精确同名的那条一出现就跳到第一行。
pub struct DeepScan {
    query: Query,
    /// 名字本身命中查询的目录：**优先深入**。用户要找的东西常常就在同名/近名
    /// 文件夹里，先进这些目录就能早点把高分结果放出来，而不是等整盘扫完
    /// （真机：整盘搜 `ziyan` 头一条要等 10 秒、扫过 6.4 万项）。
    hot: std::collections::VecDeque<(PathBuf, usize)>,
    /// 其余目录（原来的深度优先队列）。
    cold: std::collections::VecDeque<(PathBuf, usize)>,
    /// 正在读的那个目录（+ 它的深度）。批次在目录中间用完时**保留这个迭代器**，
    /// 下一批从断点继续——否则重新 `read_dir` 会把已经返回过的条目再报一遍。
    cur: Option<(std::fs::ReadDir, usize)>,
    /// 累计扫过的条目数（跨批次）。
    scanned: usize,
    /// 累计回传过的条数（跨批次，含高档命中）。
    emitted: usize,
    /// 其中「低档命中」的条数：只有这部分受 `DEEP_MAX_RESULTS` 约束。
    weak: usize,
    /// 目录名剪枝规则（与全局建库同一份名单，用户改了设置这里立刻跟着变）。
    names: DirNames,
}

impl DeepScan {
    /// `root` 的直接子项不返回（它们就在当前视图里，由本地过滤负责），
    /// 只把 root 的子目录排进队列。
    pub fn new(root: &Path, text: &str) -> Self {
        let query = Query::new(text);
        let names = DirNames::from_config();
        let mut hot = std::collections::VecDeque::new();
        let mut cold = std::collections::VecDeque::new();
        let needs_pinyin = query.needs_pinyin();
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !entry.file_type().is_ok_and(|ft| ft.is_dir()) || names.matches(&name) {
                    continue;
                }
                let fields = if needs_pinyin { pinyin_fields(&name) } else { Default::default() };
                let bucket = if query.score(&name, &fields).is_some() {
                    &mut hot
                } else {
                    &mut cold
                };
                bucket.push_back((entry.path(), 1));
            }
        }
        Self {
            query,
            hot,
            cold,
            cur: None,
            scanned: 0,
            emitted: 0,
            weak: 0,
            names,
        }
    }

    /// 还要不要再扫：队列空了**且**手上没有读一半的目录，或到了累计上限。
    ///
    /// 「队列空」不等于「扫完」：批次可能正好在一个目录中间用完，那个目录的
    /// 迭代器还在 `cur` 里等着继续。
    pub fn is_done(&self) -> bool {
        self.hit_cap() || (self.hot.is_empty() && self.cold.is_empty() && self.cur.is_none())
    }

    /// 已经扫过多少个条目（跨批次）。界面拿它显示「搜到哪了」。
    pub fn scanned(&self) -> usize {
        self.scanned
    }

    /// 是不是被上限掐停的（而不是真的扫完了）。状态栏要据此说明结果不完整。
    pub fn hit_cap(&self) -> bool {
        self.scanned >= DEEP_MAX_ENTRIES
            || self.weak >= DEEP_MAX_RESULTS
            || self.emitted >= DEEP_MAX_TOTAL
    }

    /// 续跑一批：最多返回 `want` 条，最多扫 `DEEP_BATCH_SCAN` 个条目。
    ///
    /// 扫到 `want` 条就停，剩下的目录 / 目录里剩下的条目留到下一次调用 ——
    /// 这也是「改词立刻换扫描」能生效的原因：被中断时丢掉的只是队列，
    /// 已经回传的结果不受影响。
    pub fn next_batch(&mut self, want: usize) -> Vec<DeepItem> {
        let want = want.min(DEEP_MAX_TOTAL.saturating_sub(self.emitted));
        if want == 0 || self.is_done() {
            return Vec::new();
        }
        let started = std::time::Instant::now();
        let mut out: Vec<DeepItem> = Vec::new();
        let mut scanned_here = 0usize;
        let needs_pinyin = self.query.needs_pinyin();
        // 本批里「低档命中」的条数。
        let mut weak_here = 0usize;
        loop {
            if scanned_here >= DEEP_BATCH_SCAN || self.hit_cap() || started.elapsed() >= DEEP_SLICE {
                break;
            }
            if self.cur.is_none() {
                // 名字命中查询的目录先走完，再回到普通目录。
                let next = self.hot.pop_front().or_else(|| self.cold.pop_front());
                let Some((dir, depth)) = next else { break };
                match std::fs::read_dir(&dir) {
                    Ok(iter) => self.cur = Some((iter, depth)),
                    Err(_) => continue,
                }
            }
            let Some((iter, depth)) = self.cur.as_mut() else {
                break;
            };
            let mut exhausted = false;
            let mut quota_hit = false;
            loop {
                if scanned_here >= DEEP_BATCH_SCAN
                    || self.scanned >= DEEP_MAX_ENTRIES
                    || started.elapsed() >= DEEP_SLICE
                {
                    break;
                }
                let Some(Ok(entry)) = iter.next() else {
                    exhausted = true;
                    break;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                let depth = *depth;
                self.scanned += 1;
                scanned_here += 1;
                // 纯汉字查询不建拼音。目录优先级和结果配额共用这一次打分。
                let fields = if needs_pinyin { pinyin_fields(&name) } else { Default::default() };
                let score = self.query.score_ranked(&name, &fields, is_dir_entry(ft));
                // 只进入真实目录，不能沿目录链接循环搜索。
                if ft.is_dir() && depth < DEEP_MAX_DEPTH && !self.names.matches(&name) {
                    // 目录名本身就命中查询（`紫颜` 之于 `ziyan`）→ 丢进热队列，
                    // 下一个就进它；否则照旧深度优先（插队头，先把子树走完）。
                    let bucket = if score.is_some() { &mut self.hot } else { &mut self.cold };
                    bucket.push_front((path.clone(), depth + 1));
                }
                // 打分（而不是只问「匹配吗」）：要区分高档命中（整串相等 / 名字
                // 以查询开头）和只是沾边的低档命中，两者的配额不同。
                let Some(score) = score else { continue };
                let strong = score >= crate::search::SCORE_PREFIX;
                if !strong && self.weak + weak_here >= DEEP_MAX_RESULTS {
                    // 低档配额用完：连这一批也不用再扫了（否则还要白翻两万个
                    // 条目、把后面的边角料全过滤一遍才返回）。
                    quota_hit = true;
                    break;
                }
                if !strong {
                    weak_here += 1;
                }
                let meta = entry.metadata().ok();
                let entry = crate::fs::FileEntry::from_file_type(
                    &path,
                    ft,
                    meta.as_ref().map_or(0, |m| m.len()),
                    meta.and_then(|m| m.modified().ok()),
                    false,
                );
                out.push(DeepItem { entry, fields });
                if out.len() >= want {
                    break;
                }
            }
            if exhausted {
                self.cur = None;
            }
            if out.len() >= want || quota_hit {
                break;
            }
        }
        self.emitted += out.len();
        self.weak += weak_here;
        out
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    /// 流式写出来的文件必须能被读取端原样读懂：条数、父指针、拼回的路径。
    ///
    /// 这是「构建期不再攒内存」之后最要紧的一条 —— 写与读以前在同一个函数里
    /// 对着同一个结构体干活，现在被拆成两个文件两套代码，不测就会错位。
    #[test]
    fn streamed_build_round_trips_through_the_reader() {
        let dir = std::env::temp_dir().join(format!("rove-idxb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("index.bin");

        let mut b = super::super::index_builder::Builder::create_at(target.clone()).unwrap();
        // 盘符根不进索引：顶层条目的父下标是 REC_ROOT，名字槽装完整路径。
        let data = b.push(REC_ROOT, "D:\\data", &pinyin_fields("data"), true, b'D');
        let alpha = b.push(data, "alpha.mp4", &pinyin_fields("alpha.mp4"), false, b'D');
        let sub = b.push(data, "sub", &pinyin_fields("sub"), true, b'D');
        let beta = b.push(sub, "beta.txt", &pinyin_fields("beta.txt"), false, b'D');
        assert_eq!(b.finish().unwrap(), 4);

        let view = open_view(&target).expect("刚写好的缓存必须能读");
        assert_eq!(view.count, 4);
        assert_eq!(view.parts(0), (REC_ROOT, "D:\\data"));
        assert_eq!(view.parts(1), (data, "alpha.mp4"));
        assert_eq!(view.path_of(alpha), PathBuf::from("D:\\data\\alpha.mp4"));
        assert_eq!(view.path_of(beta), PathBuf::from("D:\\data\\sub\\beta.txt"));
        // 拼音字段也要健在（池子里三个槽各自独立）。
        assert_eq!(view.slot(u32_at(view.rec(3), 8)), "beta.txt");
        assert!(!view.parts(3).1.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mapped_pinyin_matches_only_the_displayed_name() {
        crate::search::isolated_test(|dir| {
            let target = dir.join("index.D.bin");
            let mut b = super::super::index_builder::Builder::create_at(target.clone()).unwrap();
            b.push(REC_ROOT, r"D:\姐姐\相册", &pinyin_fields("相册"), true, b'D');
            b.push(REC_ROOT, r"D:\备份\徐徐", &pinyin_fields("徐徐"), true, b'D');
            b.push(REC_ROOT, "D:/姐姐/照片", &pinyin_fields("照片"), true, b'D');
            b.finish().unwrap();

            let mut idx = GlobalIndex::default();
            idx.views.push(DriveView { vol: b'D', view: open_view(&target).unwrap() });
            for q in ["xuxu", "xx", "徐徐"] {
                let hits = idx.search(q, 10);
                assert_eq!(hits.total, 1, "{q} 只应匹配末段");
                assert_eq!(hits.hits[0].name, "徐徐");
                assert_eq!(hits.hits[0].path, Path::new(r"D:\备份\徐徐"));
            }
            assert_eq!(idx.search("姐姐", 10).total, 0);
            assert_eq!(idx.search("zhaopian", 10).hits[0].name, "照片");
        });
    }

    /// 写入器中途放弃时不能留下能冒充成品的东西。
    #[test]
    fn aborted_build_leaves_no_cache_file() {
        let dir = std::env::temp_dir().join(format!("rove-idxa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("index.bin");

        let mut b = super::super::index_builder::Builder::create_at(target.clone()).unwrap();
        b.push(REC_ROOT, "D:\\x", &pinyin_fields("x"), true, b'D');
        b.abort();
        assert!(!target.exists(), "放弃的那一轮不该留下 index.bin");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "临时文件也该清掉");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 一百一十万条（超过旧的「一百万条」名额）必须完整写出去、读得回来。
    ///
    /// 这是取消名额之后唯一会真正踩坑的地方：写入器全程追加，条数超过旧上限
    /// 不该有任何路径静默截断（以前是扫到上限就 `break`）。
    #[test]
    fn build_accepts_more_than_the_old_cap() {
        const N: u32 = 1_100_000;
        let dir = std::env::temp_dir().join(format!("rove-idxc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("index.bin");

        let fields = pinyin_fields("f");
        let mut b = super::super::index_builder::Builder::create_at(target.clone()).unwrap();
        for i in 0..N {
            b.push(REC_ROOT, &format!("D:\\bulk\\f{i}"), &fields, false, b'D');
        }
        assert_eq!(b.finish().unwrap(), N);

        let view = open_view(&target).expect("超过旧上限的缓存也必须能读");
        assert_eq!(view.count, N);
        assert_eq!(view.path_of(N - 1), PathBuf::from(format!("D:\\bulk\\f{}", N - 1)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 提权子进程写好的文件被「采用」时：只有校验通过才落到正式位置，
    /// 不可读的一律丢弃 —— 否则一次坏文件就等于把用户的索引清零。
    #[test]
    fn staged_build_is_only_installed_when_readable() {
        let dir = std::env::temp_dir().join(format!("rove-idxd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let staged = dir.join("index.elevated.bin");
        let target = dir.join("index.bin");

        // 一、坏文件：不能覆盖已有缓存
        std::fs::write(&staged, b"not an index").unwrap();
        std::fs::write(&target, b"existing").unwrap();
        assert!(!install_staged(&staged, &target), "坏文件不该被采用");
        assert_eq!(std::fs::read(&target).unwrap(), b"existing");
        assert!(!staged.exists(), "坏文件该被删掉");

        // 二、好文件：原子替换，条数对得上
        let mut b = super::super::index_builder::Builder::create_at(staged.clone()).unwrap();
        b.push(REC_ROOT, "D:\\ok", &pinyin_fields("ok"), true, b'D');
        b.finish().unwrap();
        assert!(install_staged(&staged, &target));
        assert!(!staged.exists());
        let view = open_view(&target).expect("装好的文件必须能读");
        assert_eq!(view.count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 逐层遍历这条兜底路线：父指针要接得上、按名字剪枝要生效、
    /// 顶层条目要存完整路径（否则读出来的路径是残的）。
    #[test]
    fn walk_links_parents_and_prunes_by_name() {
        let base = std::env::temp_dir().join(format!("rove-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // 索引文件放在被扫描目录**外面**：写入器的临时文件就在它旁边，
        // 放里面的话它们自己会被当成条目扫进去。
        let dir = base.join("tree");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("sub/b.txt"), b"b").unwrap();
        std::fs::write(dir.join("node_modules/c.js"), b"c").unwrap();
        std::fs::write(dir.join(".git/d"), b"d").unwrap();
        let target = base.join("index.bin");

        let names = DirNames::from_names(&["node_modules"]);
        let filter = super::super::filter::IndexFilter::new(&[]);
        let stop = Arc::new(AtomicBool::new(false));
        let mut b = super::super::index_builder::Builder::create_at(target.clone()).unwrap();
        let n = walk(&dir, &mut b, &stop, &filter, &names);
        assert_eq!(n, 3, "只应留下 a.txt / sub / sub/b.txt");
        assert_eq!(b.finish().unwrap(), 3);

        let view = open_view(&target).expect("刚写好的缓存必须能读");
        let mut paths: Vec<String> = (0..view.count)
            .map(|i| view.path_of(i).to_string_lossy().into_owned())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                dir.join("a.txt").to_string_lossy().into_owned(),
                dir.join("sub").to_string_lossy().into_owned(),
                dir.join("sub").join("b.txt").to_string_lossy().into_owned(),
            ]
        );
        // 子条目的父指针必须指回它的目录，而不是「没父目录」。
        let sub_idx = (0..view.count)
            .find(|&i| view.path_of(i) == dir.join("sub"))
            .unwrap();
        let child_idx = (0..view.count)
            .find(|&i| view.path_of(i) == dir.join("sub").join("b.txt"))
            .unwrap();
        assert_eq!(view.parts(child_idx).0, sub_idx);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 按盘拆开之后：一块盘的条目、路径、名字都要各自对得上。
    ///
    /// 这是 ③ 的核心 —— 以前只有一份视图，`describe` / `path_of` 拿到的下标
    /// 天然唯一；现在得多带一个「哪块盘」，串了就变成「搜出来是别的盘的文件」。
    #[test]
    fn entries_from_two_drives_keep_their_own_paths() {
        let dir = std::env::temp_dir().join(format!("rove-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut a = super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        let data = a.push(REC_ROOT, "C:\\data", &pinyin_fields("data"), true, b'C');
        a.push(data, "alpha.mp4", &pinyin_fields("alpha.mp4"), false, b'C');
        a.finish().unwrap();

        let mut b = super::super::index_builder::Builder::create_at(dir.join("index.X.bin")).unwrap();
        b.push(REC_ROOT, "X:\\beta", &pinyin_fields("beta"), true, b'X');
        b.finish().unwrap();

        let view_a = open_view(&dir.join("index.C.bin")).unwrap();
        let view_b = open_view(&dir.join("index.X.bin")).unwrap();
        let mut idx = GlobalIndex {
            entries: Vec::new(),
            drive_scope: None,
            views: vec![
                DriveView { vol: b'C', view: view_a },
                DriveView { vol: b'X', view: view_b },
            ],
            delta: Delta::default(),
            ready: true,
            built_at: None,
            heap_bytes: 0,
        };
        assert_eq!(idx.len(), 3);

        let hits = idx.search("alpha", 10);
        assert_eq!(hits.total, 1);
        assert_eq!(hits.hits[0].path, PathBuf::from("C:\\data\\alpha.mp4"));
        assert_eq!(hits.hits[0].name, "alpha.mp4");
        assert!(!hits.hits[0].is_dir);

        // 另一块盘的条目照样查得到，路径不串。
        let hits = idx.search("beta", 10);
        assert_eq!(hits.total, 1);
        assert_eq!(hits.hits[0].path, PathBuf::from("X:\\beta"));
        assert_eq!(hits.hits[0].name, "beta");

        // 盘符前缀只在指定盘里找。
        let hits = idx.search("c: data", 10);
        assert!(hits.hits.iter().all(|h| h.path.to_string_lossy().starts_with("C:")));

        idx.set_scope(&[PathBuf::from(r"C:\")]);
        assert_eq!(idx.len(), 2);
        assert_eq!(idx.search("alpha", 10).total, 1);
        assert_eq!(idx.search("beta", 10).total, 0, "停用的盘不能继续被搜索");
        drop(idx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 汇总字段：总量是各盘之和，「上次同步」取最旧的那块盘，装了新盘之后
    /// 旧版单文件映射会被丢掉（它已经过期了）。
    #[test]
    fn meta_sums_drives_and_drops_the_legacy_view() {
        let dir = std::env::temp_dir().join(format!("rove-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut legacy = super::super::index_builder::Builder::create_at(dir.join("old.bin")).unwrap();
        legacy.push(REC_ROOT, "C:\\old", &pinyin_fields("old"), true, b'C');
        legacy.finish().unwrap();

        let mut fresh = super::super::index_builder::Builder::create_at(dir.join("new.bin")).unwrap();
        fresh.push(REC_ROOT, "C:\\new", &pinyin_fields("new"), true, b'C');
        fresh.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView { vol: 0, view: open_view(&dir.join("old.bin")).unwrap() });
        idx.refresh_meta();
        assert_eq!(idx.len(), 1, "旧版单文件缓存先当一块「不认识的盘」用着");
        idx.set_scope(&[PathBuf::from(r"D:\")]);
        assert_eq!(idx.search("old", 10).total, 0, "合并缓存也要遵守盘符范围");
        idx.set_scope(&[PathBuf::from(r"C:\")]);
        assert_eq!(idx.search("old", 10).total, 1);

        idx.views.push(DriveView { vol: b'C', view: open_view(&dir.join("new.bin")).unwrap() });
        idx.refresh_meta();
        assert_eq!(idx.views.len(), 1, "有了按盘索引，旧版单文件映射应当被丢掉");
        assert_eq!(idx.views[0].vol, b'C');
        assert_eq!(idx.len(), 1);
        assert!(idx.ready);
        assert!(idx.heap_bytes > 0);
        assert!(idx.built_at.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 运行期间新建的文件：不必重建索引，立刻就能搜到。
    #[test]
    fn delta_additions_show_up_in_results() {
        let dir = std::env::temp_dir().join(format!("rove-delta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut b = super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        b.push(REC_ROOT, "C:\\data", &pinyin_fields("data"), true, b'C');
        b.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView { vol: b'C', view: open_view(&dir.join("index.C.bin")).unwrap() });
        idx.refresh_meta();
        assert_eq!(idx.search("novel", 10).total, 0, "还没增量的搜不到");

        // 模拟监视线程报上来「刚创建了一个新文件」。
        let path = PathBuf::from("C:\\data\\novel_p4.txt");
        let name = "novel_p4.txt".to_string();
        idx.delta.push(IndexEntry {
            path: path.clone(),
            name: name.clone(),
            fields: pinyin_fields(&name),
            is_dir: false,
        });
        let hits = idx.search("novel", 10);
        assert_eq!(hits.total, 1);
        assert_eq!(hits.hits[0].path, path);
        assert_eq!(hits.hits[0].name, "novel_p4.txt");
        assert_eq!(idx.len(), 2, "增量条目也算进总数");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 运行期间删掉的文件：它还在只读映射里，但结果里不能再出现。
    #[test]
    fn delta_removals_disappear_from_results() {
        let dir = std::env::temp_dir().join(format!("rove-delta-rm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut b = super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        let data = b.push(REC_ROOT, "C:\\data", &pinyin_fields("data"), true, b'C');
        b.push(data, "gone_p4.txt", &pinyin_fields("gone_p4.txt"), false, b'C');
        b.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView { vol: b'C', view: open_view(&dir.join("index.C.bin")).unwrap() });
        idx.refresh_meta();
        assert_eq!(idx.search("gone", 10).total, 1);

        idx.delta.removed.insert(
            norm_key(Path::new("C:\\data\\gone_p4.txt")),
            (PathBuf::from("C:\\data\\gone_p4.txt"), false),
        );
        assert_eq!(idx.search("gone", 10).total, 0, "删掉的条目不该再出现在结果里");
        // 大小写不同也要能匹配上（Windows 路径不区分大小写）。
        idx.delta.removed.clear();
        idx.delta.removed.insert(
            norm_key(Path::new("c:\\DATA\\GONE_P4.TXT")),
            (PathBuf::from("c:\\DATA\\GONE_P4.TXT"), false),
        );
        assert_eq!(idx.search("gone", 10).total, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删掉再同名建回来，结果只认最新类型，不能让旧目录的分数盖过新文件。
    #[test]
    fn a_recreated_file_shows_up_once() {
        let dir = std::env::temp_dir().join(format!("rove-recreate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut b =
            super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        let data = b.push(REC_ROOT, "C:\\Users\\captain\\Downloads", &pinyin_fields("Downloads"), true, b'C');
        b.push(data, "zzztest.txt", &pinyin_fields("zzztest.txt"), true, b'C');
        b.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView {
            vol: b'C',
            view: open_view(&dir.join("index.C.bin")).unwrap(),
        });
        idx.refresh_meta();
        // 基础索引和增量行使用同一路径，不访问这条路径。
        let same = "C:\\Users\\captain\\Downloads\\zzztest.txt";
        idx.delta.push(IndexEntry {
            path: PathBuf::from(same),
            name: "zzztest.txt".to_string(),
            fields: pinyin_fields("zzztest.txt"),
            is_dir: false,
        });
        // 搜索把两行都命中：去重后只能剩一行，总数也算一行。
        let hits = idx.search("zzztest", 10);
        assert_eq!(hits.total, 1);
        assert!(!hits.hits[0].is_dir, "旧目录不能盖过同名新文件");
        assert_eq!(idx.search_dirs("zzztest", 10).total, 0);

        drop(idx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 整个目录在「关着期间」被删掉：日志里只有目录自己那一条记录，
    /// 子孙必须按前缀一并从结果里剔掉，否则还能搜到、点了却打不开。
    #[test]
    fn a_deleted_folder_hides_everything_under_it() {
        let dir = std::env::temp_dir().join(format!("rove-prefix-rm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut b =
            super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        let data = b.push(REC_ROOT, "C:\\data", &pinyin_fields("data"), true, b'C');
        let sub = b.push(data, "doomed", &pinyin_fields("doomed"), true, b'C');
        b.push(sub, "inside_p9.txt", &pinyin_fields("inside_p9.txt"), false, b'C');
        b.push(data, "keep_p9.txt", &pinyin_fields("keep_p9.txt"), false, b'C');
        b.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView {
            vol: b'C',
            view: open_view(&dir.join("index.C.bin")).unwrap(),
        });
        idx.refresh_meta();
        assert_eq!(idx.search("_p9", 10).total, 2);

        // 监视只报旧名，未必知道它是目录。
        let old = PathBuf::from(r"C:\data\doomed");
        idx.delta.removed.insert(norm_key(&old), (old, false));
        assert_eq!(
            idx.search("_p9", 10).total,
            1,
            "目录没了，它下面的文件不该还留在结果里"
        );
        assert_eq!(idx.search("keep", 10).total, 1, "别的文件不受影响");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // 临时目录通常就在默认排除的 AppData 下。只用显式规则，不依赖本机用户的设置。
    fn apply_test_delta(idx: &SharedIndex, changes: &[super::super::usn::Change], mirror: bool) {
        let names = DirNames::from_settings(&["node_modules".into()]);
        let filter = super::super::filter::IndexFilter::new(&["**/cache-?".into()]);
        apply_filtered_changes(idx, changes, mirror, &names, &filter);
    }

    #[test]
    fn a_new_search_cancels_a_waiting_unload_or_observes_it() {
        let mut usage = IndexUse::default();
        let loaded = AtomicBool::new(true);
        usage.touch();
        let old = usage.generation;
        usage.touch();
        assert!(!usage.begin_unload(old, &loaded));
        assert!(loaded.load(Ordering::Acquire));
        assert!(usage.begin_unload(usage.generation, &loaded));
        assert!(!usage.begin_unload(usage.generation, &loaded));
        usage.touch();
        assert!(!loaded.load(Ordering::Acquire));
    }

    #[test]
    fn unload_races_with_search_and_replays_the_flushed_delta() {
        crate::search::isolated_test(|dir| {
            use std::{sync::mpsc, thread, time::{Duration, Instant}};
            const TIMEOUT: Duration = Duration::from_secs(5);
            let wait = |condition: &dyn Fn() -> bool| {
                let start = Instant::now();
                while !condition() {
                    assert!(start.elapsed() < TIMEOUT, "索引线程没有完成交接");
                    thread::yield_now();
                }
            };
            // 测试临时目录可能在默认排除的 AppData 下。只装这一份缓存，不扫盘、不建监视。
            let config = crate::config::Config::config_path().unwrap();
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(config, r#"{"search_excluded_dir_names":[]}"#).unwrap();
            let roots = vec![dir.to_owned()];
            load_test_dirs(dir, &["seed"]);
            let idx = shared();
            let path = dir.join("afterseed.txt");
            std::fs::write(&path, b"x").unwrap();
            let changes = watch_delta(vec![super::super::watch::Change { path, removed: false }]);
            apply_test_delta(&idx, &changes, false);

            // 写锁在手，调用方必须能在放锁之前返回，并能取消等在写锁上的卸载。
            let write = idx.write().unwrap();
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let start = Instant::now();
                unload();
                tx.send(start.elapsed()).unwrap();
            });
            let elapsed = rx.recv_timeout(TIMEOUT).expect("unload 同步等了写锁");
            wait(&|| INDEX_WORK.try_lock().is_err());
            touch();
            drop(write);
            wait(&|| INDEX_WORK.try_lock().is_ok());
            assert!(has_data());
            assert_eq!(idx.read().unwrap().search("afterseed", 5).total, 1);

            // 这次等卸载已作决定、尚未完成落盘时再搜。用路径锁挡住 append，
            // 让重载线程必须排在 INDEX_WORK 后，而不是靠猜测磁盘耗时撞时序。
            let gate = hold_cache_paths();
            unload();
            wait(&|| !has_data());
            touch();
            let (tx, rx) = mpsc::channel();
            start_loading(move || {
                let idx = shared();
                let empty = idx.read().unwrap().views.is_empty();
                let loaded = load_cache(&idx, &roots);
                tx.send((empty, loaded)).unwrap();
            });
            assert!(LOADING.load(Ordering::Acquire));
            assert!(INDEX_WORK.try_lock().is_err());
            drop(gate);
            assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), (true, true));
            wait(&|| !LOADING.load(Ordering::Acquire));
            assert!(has_data());
            let g = idx.read().unwrap();
            assert_eq!(g.search("seed", 5).total, 2);
            assert_eq!(g.search("afterseed", 5).hits[0].path, changes[0].path);
            assert!(super::super::delta_log::take_all().is_empty());
            eprintln!("unload under write lock: {elapsed:?}; reloaded base + delta: {}", g.len());
        });
    }

    #[test]
    fn name_only_deletion_hides_old_children_but_not_the_rebuilt_tree() {
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("rove-rebuild-tree-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        set_cache_dir_override(root.join("cache"));
        let folder = root.join("tree");
        let old = folder.join("oldchild.txt");
        let new = folder.join("newchild.txt");
        let late = folder.join("latechild.txt");
        let mut base = GlobalIndex::default();
        for path in [old, root.join("tree2/keepchild.txt")] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            base.entries.push(IndexEntry { fields: pinyin_fields(&name), path, name, is_dir: false });
        }
        let idx = Arc::new(RwLock::new(base));
        let event = |path: &Path, removed| super::super::usn::Change {
            path: path.to_path_buf(), removed, is_dir: false,
        };
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&late, b"old").unwrap();
        apply_test_delta(&idx, &[event(&late, false)], false);
        assert_eq!(idx.read().unwrap().search("child", 10).total, 3);
        std::fs::remove_dir_all(&folder).unwrap();
        apply_test_delta(&idx, &[event(&folder, true)], false);
        assert_eq!(idx.read().unwrap().search("child", 10).total, 1);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&new, b"new").unwrap();
        apply_test_delta(&idx, &[event(&folder, false), event(&new, false)], false);
        let check = || {
            let g = idx.read().unwrap();
            assert_eq!(g.search("child", 10).total, 2);
            assert_eq!(g.search("newchild", 10).total, 1);
            assert_eq!(g.search("keepchild", 10).total, 1);
            assert_eq!(g.search_dirs("tree", 10).total, 1);
        };
        check();
        flush_delta_to_disk(&mut idx.write().unwrap());
        apply_test_delta(&idx, &super::super::delta_log::take_all(), false);
        check();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn late_name_only_removal_invalidates_both_tables_after_replacement() {
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("rove-late-delete-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        set_cache_dir_override(root.join("cache"));
        let folder = root.join("tree");
        let late = folder.join("old_delta.txt");
        let fresh = folder.join("fresh.txt");
        let event = |path: &Path, removed| super::super::usn::Change {
            path: path.to_path_buf(), removed, is_dir: false,
        };
        let mut results = Vec::new();
        for replace_with_file in [true, false] {
            let mut base = GlobalIndex::default();
            base.entries.push(IndexEntry {
                path: folder.join("old_base.txt"), name: "old_base.txt".into(),
                fields: pinyin_fields("old_base.txt"), is_dir: false,
            });
            let idx = Arc::new(RwLock::new(base));
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(&late, b"old").unwrap();
            apply_test_delta(&idx, &[event(&late, false)], false);
            std::fs::remove_dir_all(&folder).unwrap();
            if replace_with_file {
                std::fs::write(&folder, b"file").unwrap();
            } else {
                std::fs::create_dir(&folder).unwrap();
                std::fs::write(&fresh, b"new").unwrap();
                // 子项通知比旧目录的删除更早到达，不能把它一并清掉。
                apply_test_delta(&idx, &[event(&fresh, false)], false);
            }
            apply_test_delta(&idx, &[event(&folder, true)], false);
            let g = idx.read().unwrap();
            results.push((g.search("old_", 10).total, g.search("fresh", 10).total,
                g.search("tree", 10).total, g.search_dirs("tree", 10).total));
            if replace_with_file {
                std::fs::remove_file(&folder).unwrap();
            }
        }
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(results, [(0, 0, 1, 0), (0, 1, 1, 1)]);
    }

    #[cfg(windows)]
    #[test]
    fn case_only_rename_keeps_the_new_spelling_after_unload() {
        crate::search::isolated_test(|dir| {
            load_test_dirs(dir, &["seed"]);
            let idx = shared();
            let old = dir.join("before.txt");
            let new = dir.join("BEFORE.txt");
            std::fs::write(&old, b"x").unwrap();
            std::fs::rename(&old, &new).unwrap();
            let changes = watch_delta(vec![
                super::super::watch::Change { path: old, removed: true },
                super::super::watch::Change { path: new.clone(), removed: false },
            ]);
            apply_test_delta(&idx, &changes, true);
            let check = || {
                let hits = idx.read().unwrap().search("before.txt", 10);
                assert_eq!(hits.total, 1);
                assert_eq!(hits.hits[0].name, "BEFORE.txt");
                assert_eq!(hits.hits[0].path, new);
            };
            check();
            flush_delta_to_disk(&mut idx.write().unwrap());
            apply_test_delta(&idx, &super::super::delta_log::take_all(), false);
            check();
        });
    }

    #[cfg(windows)]
    #[test]
    fn junction_replacing_a_directory_does_not_inherit_its_children() {
        crate::search::isolated_test(|dir| {
            load_test_dirs(dir, &["tree", r"tree\old_base.txt"]);
            let idx = shared();
            let tree = dir.join("tree");
            let target = dir.join("target");
            std::fs::create_dir(&tree).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(tree.join("old_delta.txt"), b"old").unwrap();
            std::fs::write(target.join("old_delta.txt"), b"unrelated").unwrap();
            let change = |path, removed| super::super::usn::Change { path, removed, is_dir: false };
            apply_test_delta(&idx, &[change(tree.join("old_delta.txt"), false)], false);
            assert_eq!(idx.read().unwrap().search("old_", 10).total, 2);
            std::fs::remove_dir_all(&tree).unwrap();
            let made = std::process::Command::new("cmd.exe").current_dir(dir)
                .args(["/d", "/c", "mklink", "/j", "tree", "target"]).output().unwrap();
            assert!(made.status.success(), "{made:?}");
            apply_test_delta(&idx, &[change(tree.clone(), true)], false);
            let g = idx.read().unwrap();
            assert_eq!(g.search_dirs("tree", 10).total, 1);
            assert_eq!(g.search("old_", 10).total, 0);
            std::fs::remove_dir(&tree).unwrap();
            assert!(target.join("old_delta.txt").is_file());
        });
    }

    #[test]
    fn delta_prunes_excluded_ancestors_and_checks_the_actual_leaf_type() {
        let root = std::env::temp_dir().join(format!("rove-prune-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let idx = Arc::new(RwLock::new(GlobalIndex::default()));
        idx.write().unwrap().entries.push(IndexEntry {
            path: root.clone(),
            name: "seed".into(),
            fields: pinyin_fields("seed"),
            is_dir: true,
        });
        let changes = [
            ("NODE_MODULES/sub/pkg.txt", false),
            ("src/.git/refs/main", false),
            ("src/cache-A/sub/item.txt", false),
            ("src/cache-B", true),
            ("src/a.TMP", false),
            ("node_modules-old/.gitignore", false),
            ("src/report.tmp", true),
        ]
        .into_iter()
        .map(|(name, is_dir)| {
            let path = root.join(name);
            if is_dir {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"x").unwrap();
            }
            super::super::watch::Change {
                path,
                // 删除通知到达时已同名重建为目录，不能按旧的文件类型过滤。
                removed: name == "src/report.tmp",
            }
        })
        .collect();
        apply_test_delta(&idx, &watch_delta(changes), false);
        std::fs::remove_dir_all(root).unwrap();
        let g = idx.read().unwrap();
        let kept: Vec<_> = g
            .delta
            .added
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(kept, [(".gitignore", false), ("report.tmp", true)]);
    }

    /// 索引让出内存之后（托盘待机）：内存里不留增量，变化写盘；下次加载读回
    /// 校验之后仍能搜到。这是用户明确要求的「待机时不常驻内存」那条路。
    #[test]
    fn changes_while_unloaded_live_on_disk_only() {
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 缓存目录和被监视的文件分开摆：缓存目录里的东西不进增量（测试若把
        // 文件也放在缓存目录下，会被那条规则跳过，看起来像「没写盘」）。
        let root = std::env::temp_dir().join(format!("rove-diskdelta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("cache");
        let files = root.join("files");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&files).unwrap();
        set_cache_dir_override(dir.clone());
        let mut b = super::super::index_builder::Builder::create_at(drive_path(b'C')).unwrap();
        b.push(REC_ROOT, "C:\\seed", &pinyin_fields("seed"), true, b'C');
        b.finish().unwrap();

        let idx: SharedIndex = Arc::new(RwLock::new(GlobalIndex::default()));
        {
            let mut w = idx.write().unwrap();
            w.views.push(DriveView { vol: b'C', view: open_view(&drive_path(b'C')).unwrap() });
            w.refresh_meta();
        }
        // 让出内存前：内存增量里已经有一条（校验要它真实存在）。
        let first = files.join("first_while_loaded.txt");
        std::fs::write(&first, b"x").unwrap();
        let added = |path| super::super::watch::Change { path, removed: false };
        apply_test_delta(&idx, &watch_delta(vec![added(first)]), true);
        // 让出内存：内存增量落盘并清空，映射丢掉。
        {
            let mut w = idx.write().unwrap();
            flush_delta_to_disk(&mut w);
            w.views.clear();
            w.ready = false;
            assert!(w.delta.added.is_empty(), "让出内存后不该还留着增量");
        }
        // 待机期间又来一条：直接进文件，不进内存。
        let second = files.join("second_while_tray.txt");
        std::fs::write(&second, b"x").unwrap();
        let changes = watch_delta(vec![added(second), added(files.join(".git/refs/main"))]);
        apply_test_delta(&idx, &changes, true);
        {
            let w = idx.read().unwrap();
            assert!(
                w.delta.added.is_empty(),
                "待机期间内存里不该攒增量（要用户明说不要的那几 MB）"
            );
        }

        // 重新加载：映射回来 + 读回磁盘增量（逐条校验）。
        {
            let mut w = idx.write().unwrap();
            w.views.push(DriveView { vol: b'C', view: open_view(&drive_path(b'C')).unwrap() });
            w.refresh_meta();
        }
        let disk = super::super::delta_log::take_all();
        let dbg: Vec<String> = disk.iter().map(|c| c.path.display().to_string()).collect();
        assert_eq!(disk.len(), 2, "两条都该在磁盘增量里: {dbg:?}");
        apply_test_delta(&idx, &disk, false);
        {
            let w = idx.read().unwrap();
            assert_eq!(w.search("first_while_loaded", 10).total, 1);
            assert_eq!(w.search("second_while_tray", 10).total, 1);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 空闲把索引让出去（映射释放）之后，这期间新建的文件仍然要能搜到。
    ///
    /// 这是真机上的现象：搜一次 → 五分钟没搜（索引被让出）→ 在资源管理器里
    /// 新建文件 → 回来搜，结果是空的。原因是增量跟着映射一起被清掉了，
    /// 懒加载读回的又是旧索引，那段时间的变化就没人记得了。
    #[test]
    fn delta_survives_an_idle_unload() {
        let dir = std::env::temp_dir().join(format!("rove-unload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut b = super::super::index_builder::Builder::create_at(dir.join("index.C.bin")).unwrap();
        b.push(REC_ROOT, "C:\\data", &pinyin_fields("data"), true, b'C');
        b.finish().unwrap();

        let mut idx = GlobalIndex::default();
        idx.views.push(DriveView { vol: b'C', view: open_view(&dir.join("index.C.bin")).unwrap() });
        idx.refresh_meta();

        // 空闲：映射被让出（`unload` 做的事），增量留着。
        idx.views.clear();
        idx.ready = false;
        idx.heap_bytes = 0;
        idx.built_at = None;

        // 这期间新建了一个文件，监视线程把它记进增量。
        let name = "while_unloaded.txt".to_string();
        idx.delta.push(IndexEntry {
            path: PathBuf::from("C:\\data\\while_unloaded.txt"),
            name: name.clone(),
            fields: pinyin_fields(&name),
            is_dir: false,
        });

        // 再搜：懒加载把映射读回来，但这段时间的变化必须还在。
        idx.views.push(DriveView { vol: b'C', view: open_view(&dir.join("index.C.bin")).unwrap() });
        idx.refresh_meta();
        let hits = idx.search("while_unloaded", 10);
        assert_eq!(hits.total, 1, "让出内存期间新建的文件也要能搜到");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ④ 的端到端：监视目录 → 收到变更 → 进增量 → 立刻能搜到 / 删掉后搜不到。
    ///
    /// 这条测试真的去改文件系统，所以它验的是「ReadDirectoryChangesW 接线 +
    /// 解析 + 应用 + 查询」整条链，而不只是几个纯函数。
    #[test]
    fn watcher_feeds_new_files_into_the_index() {
        // apply_changes 会把删除事件同步写入磁盘增量。不能写进用户缓存或其他
        // 并行测试的日志，也不能把日志放在被监视的目录内。
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("rove-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("files");
        std::fs::create_dir_all(&dir).unwrap();
        set_cache_dir_override(root.join("cache"));
        // 监视只在索引加载之后才开（生产上也一样），所以先给它一份已映射的索引 ——
        // 没有映射时增量是直接落盘的，那是另一条路径（见 `delta_log` 的测试）。
        let base = dir.join("index.C.bin");
        let mut b = super::super::index_builder::Builder::create_at(base.clone()).unwrap();
        b.push(REC_ROOT, "C:\\seed", &pinyin_fields("seed"), true, b'C');
        b.finish().unwrap();
        let mut idx_state = GlobalIndex::default();
        idx_state
            .views
            .push(DriveView { vol: b'C', view: open_view(&base).unwrap() });
        idx_state.refresh_meta();
        let idx: SharedIndex = Arc::new(RwLock::new(idx_state));

        let (tx, rx) = std::sync::mpsc::channel();
        let watcher = super::super::watch::start(vec![dir.clone()], move |changes| {
            let _ = tx.send(changes);
        });
        // 让监视线程先把句柄打开。
        std::thread::sleep(std::time::Duration::from_millis(300));

        let file = dir.join("zzwatch_p4.txt");
        std::fs::write(&file, b"hi").unwrap();
        let mut got = Vec::new();
        for _ in 0..30 {
            match rx.recv_timeout(std::time::Duration::from_millis(150)) {
                Ok(changes) => got.extend(changes),
                Err(_) => {
                    if !got.is_empty() {
                        break;
                    }
                }
            }
            if got.iter().any(|c| c.path.ends_with("zzwatch_p4.txt") && !c.removed) {
                break;
            }
        }
        assert!(
            got.iter().any(|c| c.path.ends_with("zzwatch_p4.txt") && !c.removed),
            "监视应当报上新文件，收到的是 {:?}",
            got.iter().map(|c| c.path.display().to_string()).collect::<Vec<_>>()
        );
        apply_test_delta(&idx, &watch_delta(got), true);
        {
            let g = idx.read().unwrap();
            assert_eq!(g.search("zzwatch", 10).total, 1, "新建的文件应当立刻能搜到");
        }

        // 删掉之后：结果里不能再出现。
        std::fs::remove_file(&file).unwrap();
        let mut got = Vec::new();
        for _ in 0..30 {
            match rx.recv_timeout(std::time::Duration::from_millis(150)) {
                Ok(changes) => got.extend(changes),
                Err(_) => {
                    if !got.is_empty() {
                        break;
                    }
                }
            }
            if got.iter().any(|c| c.path.ends_with("zzwatch_p4.txt") && c.removed) {
                break;
            }
        }
        apply_test_delta(&idx, &watch_delta(got), true);
        {
            let g = idx.read().unwrap();
            assert_eq!(g.search("zzwatch", 10).total, 0, "删掉的文件不该再出现在结果里");
        }
        drop(watcher);
        drop(idx);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 用户手动删掉某一块盘的索引文件：缓存还在、时间也是新的，但覆盖不全。
    /// 这种情况必须重建，否则那块盘永远搜不到。旧版单文件缓存当它覆盖一切。
    #[test]
    fn missing_drive_file_counts_as_incomplete() {
        let roots = vec![PathBuf::from("C:\\"), PathBuf::from("D:\\")];
        assert!(!covers_all_roots(&[], &roots), "没有缓存 = 不覆盖");
        assert!(covers_all_roots(&[b'C', b'D'], &roots));
        assert!(!covers_all_roots(&[b'C'], &roots), "少了 D 盘");
        assert!(!covers_all_roots(&[b'D'], &roots), "少了 C 盘");
        // 旧版单文件缓存（没有盘符）当成全都有，免得升级后立刻全量重扫一次。
        assert!(covers_all_roots(&[0], &roots));
        assert!(covers_all_roots(&[b'C', b'D', b'E'], &roots), "多出来的盘不算问题");
        // 检索范围为空时不该报「不完整」（不需要覆盖任何盘）。
        assert!(covers_all_roots(&[b'C'], &[]));
    }

    /// 看板在索引没映射进内存时靠 `cache_meta` 说话：一盘一份文件之后，它必须
    /// 把各盘的条数/字节加起来，否则会显示「索引未构建」——而搜索其实能用。
    ///
    /// 注：这条测试会把进程的缓存目录指向临时目录，所以放在同一个测试里
    /// 一次性完成（其它测试都用显式路径，不读这个全局）。
    #[test]
    fn cache_meta_sums_one_file_per_drive() {
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rove-meta2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        set_cache_dir_override(dir.clone());

        // 还没建过：不该报出任何数字。
        assert!(cache_meta().is_none());

        let mut c = super::super::index_builder::Builder::create_at(drive_path(b'C')).unwrap();
        c.push(REC_ROOT, "C:\\a", &pinyin_fields("a"), true, b'C');
        c.push(REC_ROOT, "C:\\b", &pinyin_fields("b"), true, b'C');
        c.finish().unwrap();
        let mut d = super::super::index_builder::Builder::create_at(drive_path(b'D')).unwrap();
        d.push(REC_ROOT, "D:\\x", &pinyin_fields("x"), true, b'D');
        d.finish().unwrap();

        let meta = cache_meta().expect("两块盘的缓存都该被发现");
        assert_eq!(meta.count, 3, "条数是各盘之和");
        let files = std::fs::metadata(drive_path(b'C')).unwrap().len()
            + std::fs::metadata(drive_path(b'D')).unwrap().len();
        assert_eq!(meta.bytes, files, "字节数是各盘文件之和");
        assert!(meta.built_at.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_this_builds_enabled_and_finished_drives_are_adopted() {
        let _serial = TEST_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rove-adopt-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        set_cache_dir_override(dir.clone());
        let idx = Arc::new(RwLock::new(GlobalIndex::default()));
        let roots = [PathBuf::from(r"C:\")];
        let mut installed = Vec::new();
        let stop = AtomicBool::new(false);
        let write = |path, vol, name| {
            let mut b = super::super::index_builder::Builder::create_at(path).unwrap();
            b.push(REC_ROOT, name, &pinyin_fields(name), true, vol);
            b.finish().unwrap();
        };
        write(drive_path(b'C'), b'C', r"C:\old");
        write(drive_stage_path(b'D'), b'D', r"D:\unselected");
        adopt_ready_drives(&idx, &roots, &mut installed, &stop);
        assert!(installed.is_empty(), "同秒旧缓存和范围外的盘都不算本轮结果");
        assert!(drive_stage_path(b'D').exists());
        write(drive_stage_path(b'C'), b'C', r"C:\fresh");
        stop.store(true, Ordering::Relaxed);
        adopt_ready_drives(&idx, &roots, &mut installed, &stop);
        assert!(installed.is_empty(), "取消后不再接收结果");
        stop.store(false, Ordering::Relaxed);
        adopt_ready_drives(&idx, &roots, &mut installed, &stop);
        assert_eq!(installed, [b'C']);
        assert_eq!(idx.read().unwrap().search("fresh", 10).total, 1);
        drop(idx);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 关着 Rove 期间改过文件：即使还没到过期间隔，这份缓存也不算「新」，
    /// 第一次搜索就该在后台补一轮。
    #[test]
    fn a_closed_period_makes_the_cache_stale() {
        let now = 1_000_000u64;
        let built = now - 60; // 一分钟前建的
        // 没有关闭标记（首次运行 / 上次被强杀）：不知道中间发生了什么 → 不新。
        assert!(!is_fresh_enough(built, now, 60, None));
        // 上次关闭是在缓存建好之后 → 中间有未知变化 → 不新。
        assert!(!is_fresh_enough(built, now, 60, Some(built + 10)));
        // 上次关闭早于缓存（这一轮建过库 / 已经对过账）→ 中间没有未知变化 → 新。
        assert!(is_fresh_enough(built, now, 60, Some(built - 10)));
        // 超过间隔照样不新。
        assert!(!is_fresh_enough(now - 4000, now, 60, Some(0)));
    }

    /// 「用到才刷」的判定：只有「已就绪 + 配置开着 + 确实旧了」才重建。
    #[test]
    fn staleness_rule() {
        use std::time::{Duration, SystemTime};
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let ten_min_ago = now - Duration::from_secs(600);
        // 9 分钟前构建的，阈值 10 分钟 → 还不旧。
        assert!(!is_stale(true, Some(ten_min_ago + Duration::from_secs(60)), 10, now));
        // 正好 10 分钟 → 算旧。
        assert!(is_stale(true, Some(ten_min_ago), 10, now));
        // 关掉这个功能（0 分钟）→ 永远不重建。
        assert!(!is_stale(true, Some(ten_min_ago), 0, now));
        // 索引没就绪（正在建 / 没加载）→ 不重建。
        assert!(!is_stale(false, Some(ten_min_ago), 10, now));
        // 没有构建时间 → 不重建。
        assert!(!is_stale(true, None, 10, now));
        // 时钟倒着走 → 不重建（否则每搜一次都扫盘）。
        assert!(!is_stale(true, Some(now + Duration::from_secs(60)), 10, now));
    }

    /// 取消一百万条这个名额之后，头里的条数不能再被截断。
    #[test]
    fn cache_header_no_longer_clamps_entry_count() {
        let mut header = [0u8; HEADER_LEN];
        header[..8].copy_from_slice(&CACHE_MAGIC);
        header[8..12].copy_from_slice(&CACHE_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&3_000_000u32.to_le_bytes());
        header[16..20].copy_from_slice(&(REC_SIZE as u32).to_le_bytes());
        let meta = parse_cache_header(&header, 99_999).expect("合法头应当能解析");
        assert_eq!(meta.count, 3_000_000, "条数不该再被旧上限截断");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> IndexEntry {
        IndexEntry {
            path: PathBuf::from(format!("D:\\data\\{name}")),
            name: name.to_string(),
            fields: crate::search::pinyin_fields(name),
            is_dir: false,
        }
    }

    fn named(name: &str, is_dir: bool) -> IndexEntry {
        IndexEntry {
            is_dir,
            ..entry(name)
        }
    }

    #[test]
    fn deep_scan_matches_the_index_for_mixed_queries() {
        crate::search::isolated_test(|root| {
            let dir = root.join("sub");
            std::fs::create_dir(&dir).unwrap();
            let name = "旅行音乐合集.MP3";
            std::fs::write(dir.join(name), b"x").unwrap();
            let mut idx = GlobalIndex::default();
            idx.entries.push(entry(name));
            for q in ["合集 yy", "音乐 lvxing", "lüxing", "合集 mp3", "合集 无关"] {
                let mut scan = DeepScan::new(root, q);
                let (count, _) = drain(&mut scan);
                assert_eq!(count, idx.search(q, 10).total, "{q}");
            }
        });
    }

    /// 吸附窗只要文件夹：过滤必须在截断之前，否则文件占满名额会让文件夹消失。
    /// 深度搜索必须能「分批续跑」：第一批只给 `want` 条，剩下的还在队列里，
    /// 再调一次能继续拿到，扫完才 `is_done`（批次由后台线程连续拉，
    /// 不是等用户滚动）。
    #[test]
    fn deep_scan_resumes_between_batches() {
        let root = std::env::temp_dir().join(format!("rove-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::create_dir_all(root.join("a").join("nest")).unwrap();
        // 直接子项不算深度结果（它们就在当前视图里）。
        std::fs::write(root.join("bengugu.txt"), b"x").unwrap();
        // 深度结果 3 条：一级 2 条 + 二级 1 条。
        std::fs::write(root.join("a").join("bengugu-1.mp4"), b"x").unwrap();
        std::fs::write(root.join("a").join("nest").join("bengugu-2.mp4"), b"x").unwrap();
        std::fs::write(root.join("b").join("bengugu-3.mp4"), b"x").unwrap();

        let mut scan = DeepScan::new(&root, "bengugu");
        assert!(!scan.is_done(), "还没扫完就先报完了");
        assert!(scan.next_batch(0).is_empty());
        assert_eq!(scan.scanned(), 0);
        let first = scan.next_batch(2);
        assert_eq!(first.len(), 2, "第一批只该给 2 条");
        let rest = scan.next_batch(10);
        assert_eq!(rest.len(), 1, "第二批该给剩下那 1 条");
        assert!(scan.is_done());
        assert!(scan.next_batch(10).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 名字埋在很深的子目录里也必须能在**第一批**就碰到。
    ///
    /// 造一棵「每层都有几十个无关文件」的树，把 `bengugu` 放在第 5 层：
    /// 深度优先走同一条路径上的几层就到，不会被同层的大目录挡在后面。
    #[test]
    fn deep_scan_reaches_deeply_nested_name() {
        let root = std::env::temp_dir().join(format!("rove-deep-nest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut level = root.clone();
        for d in 0..5 {
            for i in 0..40 {
                let _ = std::fs::write(
                    level.join(format!("其他素材-{d}-{i}.mp4")),
                    b"x",
                );
            }
            level = level.join(format!("合集{d}"));
            std::fs::create_dir_all(&level).unwrap();
        }
        std::fs::create_dir_all(level.join("bengugu")).unwrap();
        // 根目录再挂 20 个各 40 个文件的旁支：广度优先得先扫完这 800 条才轮到
        // 第 5 层，深度优先只要顺着链走 5 层。
        for i in 0..20 {
            let side = root.join(format!("旁支{i}"));
            std::fs::create_dir_all(&side).unwrap();
            for j in 0..40 {
                let _ = std::fs::write(side.join(format!("旁支{i}-{j}.mp4")), b"x");
            }
        }

        // 遍历顺序取决于 `read_dir` 给的顺序，所以这里不赌「第几个扫到」。
        // 深度优先真正保证的是**子树扫完才回到兄弟**：同一个旁支的条目必须
        // 连成一段，不会和别的旁支交替出现 —— 否则深层命中会被上层的大目录
        // 无限推后（用户看到的「怎么半天只有一个」）。
        let mut scan = DeepScan::new(&root, ".mp4");
        let mut order: Vec<String> = Vec::new();
        while !scan.is_done() {
            for item in scan.next_batch(DEEP_BATCH) {
                order.push(item.entry.name.clone());
            }
        }
        assert!(!order.is_empty(), "一条都没扫到，fixture 有问题");
        for i in 0..20 {
            let at: Vec<usize> = order
                .iter()
                .enumerate()
                .filter(|(_, n)| n.starts_with(&format!("旁支{i}-")))
                .map(|(idx, _)| idx)
                .collect();
            assert!(!at.is_empty(), "旁支{i} 的文件一个都没扫到");
            assert_eq!(
                at.last().unwrap() - at.first().unwrap() + 1,
                at.len(),
                "旁支{i} 的文件被别的目录打断了（深度优先没生效）"
            );
        }

        // 再确认深层可命中：直系链上的 bengugu 也能扫到。
        let mut scan = DeepScan::new(&root, "bengugu");
        let mut found = false;
        while !scan.is_done() && !found {
            found = scan
                .next_batch(DEEP_BATCH)
                .iter()
                .any(|i| i.entry.is_dir && i.entry.name == "bengugu");
        }
        assert!(found, "第 5 层的 bengugu 一直没被扫到");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 攒一批文件：`n` 个，名字由闭包给。
    fn fixture_files(tag: &str, n: usize, name_of: impl Fn(usize) -> String) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("rove-deep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // 根目录的直接子项由本地过滤负责，深搜只扫子目录，所以文件放进一层子目录。
        let sub = root.join("合集");
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..n {
            let _ = std::fs::write(sub.join(name_of(i)), b"x");
        }
        root
    }

    /// 跑完整个扫描，返回 (总条数, 批次数)。
    fn drain(scan: &mut DeepScan) -> (usize, usize) {
        let mut total = 0usize;
        let mut batches = 0usize;
        while !scan.is_done() {
            batches += 1;
            total += scan.next_batch(DEEP_BATCH).len();
            if batches > 200 {
                panic!("批次失控：{total}");
            }
        }
        (total, batches)
    }

    /// 低档命中（只是沾边）必须卡在配额上，而且卡在**条**上不是批次边界上：
    /// 以前每批 300 条整批塞进来再看上限，1 万的上限实测能跑到 10 200 条。
    #[test]
    fn deep_scan_stops_exactly_at_weak_cap() {
        let root = fixture_files("weak-cap", DEEP_MAX_RESULTS + 137, |i| {
            format!("zz-beam-{i}.mp4")
        });
        let mut scan = DeepScan::new(&root, "beam");
        let (total, _) = drain(&mut scan);
        assert_eq!(total, DEEP_MAX_RESULTS, "低档命中必须正好停在配额上");
        assert!(scan.hit_cap(), "被上限掐停的要能问出来（状态栏要说话）");
        // 掐停之后不能再吐命中。**不要**按「批次数 ≤ 配额 / 批大小」来断言：
        // 一批何时结束有两把尺子 —— 攒满 `want` 条，或者一片 `DEEP_SLICE`（60ms）
        // 时间用完。机器忙的时候（跑全量测试、机械盘）时间先到，一批就不满，
        // 批次数自然多于「理想值」，按批次数断言等于在赌测试机的负载。
        assert!(
            scan.next_batch(DEEP_BATCH).is_empty(),
            "到了配额就不该再有命中"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 高档命中（名字以查询开头）不占配额：用户按前缀搜自己命名的一批视频，
    /// 要的是「全找齐」，不是前 1000 个。900 多条必须一条不少地全回来。
    #[test]
    fn deep_scan_prefix_hits_are_not_capped() {
        let n = DEEP_MAX_RESULTS + 437;
        let root = fixture_files("prefix-cap", n, |i| format!("beam-{i}.mp4"));
        let mut scan = DeepScan::new(&root, "beam");
        let (total, _) = drain(&mut scan);
        assert_eq!(total, n, "前缀命中不该被配额掐掉");
        assert!(!scan.hit_cap(), "这不是被上限掐停的");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 看板的「磁盘缓存统计」不能读错：魔数 / 版本 / 记录大小任一不符都当没缓存，
    /// 否则会对着一个旧格式文件报出错误的条目数。
    #[test]
    fn cache_header_is_parsed_and_validated() {
        let mut header = [0u8; HEADER_LEN];
        header[..8].copy_from_slice(b"ROVEIDX1");
        header[8..12].copy_from_slice(&CACHE_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&1234u32.to_le_bytes());
        header[16..20].copy_from_slice(&(REC_SIZE as u32).to_le_bytes());
        header[32..40].copy_from_slice(&1_700_000_000u64.to_le_bytes());

        let meta = parse_cache_header(&header, 99_999).expect("合法头应当能解析");
        assert_eq!(meta.count, 1234);
        assert_eq!(meta.bytes, 99_999);
        assert!(meta.built_at.is_some());

        let mut bad_magic = header;
        bad_magic[0] = b'X';
        assert!(parse_cache_header(&bad_magic, 99_999).is_none(), "魔数不符");

        let mut bad_version = header;
        bad_version[8..12].copy_from_slice(&(CACHE_VERSION + 1).to_le_bytes());
        assert!(
            parse_cache_header(&bad_version, 99_999).is_none(),
            "版本不符"
        );

        let mut bad_rec = header;
        bad_rec[16..20].copy_from_slice(&7u32.to_le_bytes());
        assert!(
            parse_cache_header(&bad_rec, 99_999).is_none(),
            "记录大小不符"
        );

        assert!(parse_cache_header(&header[..16], 99_999).is_none(), "头太短");
        assert!(parse_cache_header(&header, 20).is_none(), "文件比头还短");
    }

    /// 但绝对上限还在：搜「沾边」的词最多到 `DEEP_MAX_TOTAL` 条就收手。
    #[test]
    fn deep_scan_hard_cap_bounds_memory() {
        // 前缀命中不受配额限制，靠绝对上限兜住。
        let root = fixture_files("hard-cap", DEEP_MAX_TOTAL + 200, |i| {
            format!("beam-{i}.mp4")
        });
        let mut scan = DeepScan::new(&root, "beam");
        let (total, _) = drain(&mut scan);
        assert!(total <= DEEP_MAX_TOTAL, "绝对上限没兜住：{total}");
        assert!(scan.hit_cap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn primary_spelling_beats_heteronyms_before_truncation() {
        let mut idx = GlobalIndex::default();
        // 姐 = jie / ju / xu / zu。即使是短目录的整名命中，也不能靠异读抢走名额。
        idx.entries.push(named("姐姐", true));
        idx.entries.push(named("姐姐的相册", true));
        idx.entries.push(entry("春风徐徐吹过湖面的录音.mp3"));
        idx.entries.push(entry("archiveXUXU2026.txt"));
        idx.entries.push(named("备份里的旭旭相册", true));

        let hits = idx.search("D:XuXu", 3).hits;
        let names: Vec<_> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names,
            ["备份里的旭旭相册", "春风徐徐吹过湖面的录音.mp3", "archiveXUXU2026.txt"]
        );
        assert_eq!(idx.search_dirs("xuxu", 1).hits[0].name, "备份里的旭旭相册");
    }

    #[test]
    fn search_dirs_filters_before_truncating() {
        let mut idx = GlobalIndex::default();
        // 完全同名的一堆文件稳居榜首（整串相等 > 前缀），把名额占满。
        for _ in 0..60 {
            idx.entries.push(entry("power"));
        }
        idx.entries.push(named("PowerShell", true));
        // 前提：只取 1 条时被文件占住。
        let all = idx.search("power", 1);
        assert_eq!(all.hits.len(), 1);
        assert!(!all.hits[0].is_dir, "前提：文件应占满前几名");
        // 只要文件夹：同名文件夹必须还在。
        let dirs = idx.search_dirs("power", 1);
        assert_eq!(dirs.hits.len(), 1, "文件夹被文件挤出结果了");
        assert_eq!(dirs.hits[0].name, "PowerShell");
        assert_eq!(dirs.total, 1, "total 应是过滤后的文件夹总数");
    }

    /// 默认名单（用户可在设置里改）。
    fn default_names() -> DirNames {
        DirNames::from_names(DEFAULT_EXCLUDED_DIR_NAMES)
    }

    #[test]
    fn noise_dir_names_match_case_insensitively() {
        // 各种大小写形式都应命中（这是剪枝的前提）。
        for n in [
            "windows",
            "WINDOWS",
            "Windows",
            "WiNdOwS",
            "Program Files",
            "PROGRAM FILES (X86)",
            "$Recycle.Bin",
            "System Volume Information",
            "AppData",
            "NODE_MODULES",
            ".git",
            ".GIT",
            "target",
            "my_program",
        ] {
            assert!(default_names().matches(n), "{n} 应被判为噪音目录");
        }
        // 仅子串相同或前缀相同不应命中（旧版是全等匹配，必须保持）。
        for n in [
            "MyWindows",
            "windows.old",
            "windowsx",
            "Program",
            "ProgramFiles",
            "git",
            "appdata.local",
            "System",
            "",
        ] {
            assert!(!default_names().matches(n), "{n} 不应被判为噪音目录");
        }
    }

    /// 点开头的目录一律剪掉：开发工具缓存与版本库元数据都落这一类，
    /// 逐个维护名单维护不完。点开头的**文件**不受影响（剪枝只看目录名）。
    #[test]
    fn dot_directories_are_always_skipped() {
        for n in [
            ".git",
            ".cargo",
            ".rustup",
            ".cache",
            ".npm",
            ".deno",
            ".local",
            ".zcompcache",
            ".codebuddy",
            ".codebuddy-server-cn",
            ".vscode",
            ".某个新工具的缓存",
        ] {
            assert!(default_names().matches(n), "{n} 应被判为噪音目录");
        }
        for n in ["git", "cargo", "rustup", "cache", "vscode"] {
            assert!(!default_names().matches(n), "{n} 不应被判为噪音目录");
        }
    }

    /// 名单是用户可编辑的：从名单里删掉的名字必须真的不再被剪枝。
    ///
    /// 「我把软件和资料都放在 my_program 里，一搜全是空的」就是这么来的 ——
    /// 以前这份名单写死在代码里，用户在设置里根本看不见、也改不了。
    #[test]
    fn user_can_take_a_name_off_the_skip_list() {
        let names = DirNames::from_names(&["node_modules", "target"]);
        assert!(names.matches("node_modules"));
        assert!(!names.matches("my_program"), "从名单里拿掉的目录不该再跳过");
        assert!(!names.matches("Windows"), "内置名单已经不再是硬编码的");
        // 空名单 = 只保留「点开头一律跳过」那条铁律。
        let none = DirNames::from_names(&[]);
        assert!(!none.matches("appdata"));
        assert!(none.matches(".git"));
    }

    #[test]
    fn user_exclusions_align_on_separators() {
        // 空规则：不误伤任何路径。
        let empty = super::super::filter::IndexFilter::new(&[]);
        assert!(!empty.is_skipped_dir(Path::new(r"D:\other")));
        assert!(!empty.is_skipped_dir(Path::new(r"D:\Cache\x")));

        // 目录前缀（无通配符）自动追加 /** 匹配整棵子树，且大小写/分隔符不敏感。
        let f = super::super::filter::IndexFilter::new(&[
            "D:\\Cache".to_string(),
            "E:/Temp Files".to_string(),
        ]);
        assert!(f.is_skipped_dir(Path::new(r"d:\cache\a\b")));
        assert!(f.is_skipped_dir(Path::new(r"D:\Cache")));
        assert!(f.is_skipped_dir(Path::new(r"e:/temp files/x.txt")));
        assert!(!f.is_skipped_dir(Path::new(r"d:\cache-old\a")));
        assert!(!f.is_skipped_dir(Path::new(r"d:\other")));
    }

    #[test]
    fn filter_blocks_garbage_extensions() {
        // 默认垃圾后缀无论大小写均被拦截。
        let f = super::super::filter::IndexFilter::new(&[]);
        assert!(f.is_skipped_file(Path::new(r"D:\\a.LOG")));
        assert!(f.is_skipped_file(Path::new(r"D:\\b.tmp")));
        assert!(f.is_skipped_file(Path::new(r"D:\\c.crdownload")));
        assert!(!f.is_skipped_file(Path::new(r"D:\\src\\main.rs")));
        assert!(!f.is_skipped_file(Path::new(r"D:\\报告.docx")));
    }

    #[test]
    fn default_names_skip_system_dirs() {
        // 系统/缓存目录按**名字**跳过，任意盘符、任意层级都成立。
        let names = default_names();
        for n in ["Windows", "System32", "AppData", "Local", "Program Files", "Git"] {
            let want = !matches!(n, "System32" | "Local" | "Git");
            assert_eq!(names.matches(n), want, "{n} 判定不符预期");
        }
        // 默认名单不再滤掉用户自己的目录名字（旧版把这些写死在代码里）。
        assert!(!names.matches("Projects"));
    }

    #[test]
    fn filter_user_glob_matches() {
        // 用户通配符（含 */?）按原样匹配。
        let f = super::super::filter::IndexFilter::new(&[
            "**/*.log".to_string(),
            r"D:\cache".to_string(),
        ]);
        assert!(f.is_skipped_file(Path::new(r"D:\x\y.log")));
        assert!(f.is_skipped_dir(Path::new(r"D:\cache\sub\a.bin")));
        assert!(!f.is_skipped_dir(Path::new(r"D:\cache-old\a.bin")));
        assert!(!f.is_skipped_dir(Path::new(r"D:\Projects\cache\a.bin")));
    }

    // appended-marker


    #[test]
    fn system_drive_detection_is_normalized() {
        // 自洽构造：按宿主环境变量（缺省 C:）推导系统盘符。
        let sys = std::env::var("SystemDrive")
            .or_else(|_| std::env::var("SYSTEMDRIVE"))
            .unwrap_or_else(|_| "C:".to_string());
        let letter = sys
            .trim_end_matches(['\\', '/'])
            .chars()
            .next()
            .unwrap_or('C');
        // 带/不带尾斜杠、大小写差异都应识别为同一系统盘。
        assert!(is_system_drive(Path::new(&format!("{letter}:\\"))));
        assert!(is_system_drive(Path::new(&format!("{letter}:"))));
        assert!(is_system_drive(Path::new(&format!(
            "{}:\\",
            letter.to_ascii_lowercase()
        ))));
        // 另一盘符不应误判。
        let other = if letter.eq_ignore_ascii_case(&'C') { 'D' } else { 'C' };
        assert!(!is_system_drive(Path::new(&format!("{other}:\\"))));
    }

    #[test]
    fn search_reports_untruncated_total() {
        let mut idx = GlobalIndex::default();
        for i in 0..10 {
            idx.entries.push(entry(&format!("file{i}.txt")));
        }
        // 上限宽于命中数：不截断，total 等于命中数。
        let r = idx.search("file", 100);
        assert_eq!(r.total, 10);
        assert_eq!(r.hits.len(), 10);
        // 上限窄于命中数：结果截断，但 total 仍回报全量命中数。
        let r = idx.search("file", 3);
        assert_eq!(r.total, 10, "截断后 total 必须仍是全量命中数");
        assert_eq!(r.hits.len(), 3);
        // 空查询：零命中。
        let r = idx.search("   ", 10);
        assert_eq!(r.total, 0);
        assert!(r.hits.is_empty());
    }
}
