//! 拼音检索引擎（Phase 5，核心移植自 stools `core/matcher.rs`）。
//!
//! - `pinyin_fields`：为文件名预计算首选读音的全拼与所有候选首字母。
//! - `Query`：查询对 name / 全拼 / 简拼做**连续**匹配，
//!   支持全拼（wangyiyun）、简拼（wyy）、原文汉字、大小写不敏感。
//!   **不支持「跳着凑」的模糊命中**：`ziyan` 只能命中连着的 `ziyan`，
//!   不许从 `Customi**z**ed … **i** … **y** … **a** … **n**` 里各取一个字母凑
//!   出来。需要放宽时由用户自己用空格分词（`m 4` 命中 `mp4`）。
//! - 纯 ASCII 名只查一份小写原文，不查拼音字典。

use pinyin::ToPinyinMulti;

/// 单个字符的全部拼音写法（多音字给出多个）；非汉字返回空。
///
/// `pinyin_fields` 的全拼只存首选读音。需要按字匹配其它读音的调用方用这个。
pub fn char_pinyins(ch: char) -> Vec<&'static str> {
    match ch.to_pinyin_multi() {
        Some(multi) => multi.into_iter().map(|p| p.plain()).collect(),
        None => Vec::new(),
    }
}

/// 一个条目的预计算拼音字段。
///
/// 不存反向定位表：只有屏幕上几十行的子串高亮才需要反查（见 [`original_range`]）。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PinyinFields {
    pub full: Box<str>,
    /// 每个字的候选首字母依次拼接，只能用于预筛，匹配时每个字只能取一个。
    /// 纯 ASCII 名只查 `full`，这里留空。
    pub abbr: Box<str>,
}

fn fold_latin(ch: char) -> char {
    match ch {
        'ü' | 'Ü' => 'v',
        _ => ch.to_ascii_lowercase(),
    }
}

/// 计算 name 的全拼 / 简拼。
pub fn pinyin_fields(input: &str) -> PinyinFields {
    if input.is_ascii() {
        return PinyinFields {
            full: input.to_ascii_lowercase().into(),
            abbr: Box::default(),
        };
    }

    let mut full = String::with_capacity(input.len() + 8);
    let mut abbr = String::with_capacity(input.len());
    for ch in input.chars() {
        if let Some(multi) = ch.to_pinyin_multi() {
            // 不能把异读插进全拼，否则「吖静」会变成 yaajing，打 yajin 就搜不到了。
            full.push_str(multi.get(0).plain());
            // 保持原索引格式：同一字的候选首字母按字典顺序去重。
            let start = abbr.len();
            for py in multi {
                let letter = py.first_letter();
                if !abbr[start..].contains(letter) {
                    abbr.push_str(letter);
                }
            }
        } else {
            let folded = fold_latin(ch);
            full.push(folded);
            abbr.push(folded);
        }
    }

    // `ü` → `v`：一个字符换一个字符，反查时的字符位置不受影响。
    let full = if full.contains('ü') {
        full.replace('ü', "v")
    } else {
        full
    };
    PinyinFields {
        full: full.into(),
        abbr: abbr.into(),
    }
}

/// 查询归一化：转小写，并把 `ü` 换成 `v`。
///
/// 拼音库给的是带两点的 `lü`，而中文用户几乎一律打 `lv`（`lüxing` 要打特殊
/// 字符）——不归一化就等于「旅行」搜不到。索引侧同样把 `ü` 存成 `v`（见
/// [`pinyin_fields`]），两边一致才能命中。
fn normalize_query(q: &str) -> String {
    let lower = q.to_lowercase();
    if lower.contains('ü') {
        lower.replace('ü', "v")
    } else {
        lower
    }
}

/// 旧索引的简拼仍可能保留 ü / Ü，全拼也可能保留 Ü。只在查 v 时按需兼容。
fn folded_field<'a>(field: &'a str, q: &str) -> std::borrow::Cow<'a, str> {
    if q.contains('v') && field.contains(['ü', 'Ü']) {
        field.replace(['ü', 'Ü'], "v").into()
    } else {
        field.into()
    }
}

/// 打分档位（越大越靠前）：整串相等 > 前缀 > 词首 > 首选读音整音节
/// > 任意子串 > 异读全拼 > 简拼 > 异读简拼。
///
/// 以前三个字段一律交给 nucleo 做**模糊**匹配：它允许顺着字符顺序跳着找，
/// 于是 `bengugu` 能命中「桥本雅(`ben`)…菇(`gu`)菇(`gu`)」这种跨字拼起来的
/// 长串 —— 满屏噪音，而真正同名的文件夹反而沉在后面甚至挤不进来。
/// 现在全是**连续**命中分档，跳着凑的路径整个删掉了（见模块头的说明）。
const SCORE_EXACT: u16 = 900;
pub const SCORE_PREFIX: u16 = 700;
const SCORE_WORD: u16 = 550;
const SCORE_CONTAINS: u16 = 420;
/// 拼音**整音节**命中档：查询正好是整个字的读音拼起来的（`ziyan` = 紫+颜）。
///
/// 它必须高于「扁平拼音串里凑巧切到一段」（`子压你` 的 `ziyan|i`、`子様` 的
/// `ziyan|g`，都是 `SCORE_CONTAINS` 420）：字面一样长的一段拼音，跨整字的
/// 那个才是用户想找的。但整音节仍然低于原文命中（`SCORE_WORD` 550 以上）——
/// 打 `bengugu` 时真正叫 `bengugu` 的条目要压过拼音拼出来的一切。
const SCORE_PINYIN_CONTAINS: u16 = 500;
// 仅靠异读拼出的整名（例如「姐姐」两个字都读 xu），加上文件夹和短名的
// 最高 64 分也不能压过 420 分的原文/首选全拼子串。简拼也留出同样的间距。
const SCORE_ALT_EXACT: u16 = 355;
const SCORE_ALT_PREFIX: u16 = 350;
const SCORE_ALT_CONTAINS: u16 = 345;
const SCORE_ABBR_EXACT: u16 = 340;
const SCORE_ABBR_PREFIX: u16 = 320;
const SCORE_ABBR_CONTAINS: u16 = 300;
const ALT_ABBR_PENALTY: u16 = 110;

/// 名字长短与「是不是文件夹」的加成（与 pulse 一致：文件夹 +40、短名优先）。
///
/// 同分时文件夹排前是用户在资源管理器 / pulse 里习惯的次序；短名优先让
/// 「Terminal」压过「Terminal_Server_Setup_v2.3.log」。
fn rank_bonus(is_dir: bool, name_chars: usize) -> u16 {
    let short = 24usize.saturating_sub(name_chars) as u16;
    (if is_dir { 40 } else { 0 }) + short
}

/// 命中位置是否落在「词首」：前一个字符不是字母数字（空格、`-`、`_`、`.`…）。
fn word_start(hay: &str, pos: usize) -> bool {
    hay[..pos]
        .chars()
        .next_back()
        .map_or(true, |c| !c.is_alphanumeric())
}

/// 原文/全拼字段的子串分档。`hay` 必须已经小写化（`full`/`abbr` 天然是）。
/// 前缀命中「正好断在分隔符上」的加分（仍远小于 `SCORE_EXACT`，不会串档）。
///
/// 拼音是扁平拼接的，`ziyan` 既能落在「紫颜」的 `ziyan` 上，也能落在
/// 「子様」（`ziyang`）的前五个字母上。两者在前缀档同分，只能靠名字长短
/// 决胜负，于是短名「子様」反而压过「紫颜」。命中后面紧跟分隔符（`-`、`_`、
/// `.`、空格）说明这是**完整音节**，给一点加分把它顶上去。
const SCORE_BOUNDARY: u16 = 30;

/// 命中（占 `len` 字符）之后是否正好是分隔符或串尾。
fn boundary_after(hay: &str, byte_end: usize) -> bool {
    match hay[byte_end..].chars().next() {
        None => true,
        Some(c) => !c.is_alphanumeric(),
    }
}

fn substring_tier(hay: &str, q: &str) -> u16 {
    let Some(pos) = hay.find(q) else {
        return 0;
    };
    if pos == 0 {
        if hay.len() == q.len() {
            SCORE_EXACT
        } else if boundary_after(hay, pos + q.len()) {
            SCORE_PREFIX + SCORE_BOUNDARY
        } else {
            SCORE_PREFIX
        }
    } else if word_start(hay, pos) {
        SCORE_WORD
    } else {
        SCORE_CONTAINS
    }
}

/// 拼音里的一段匹配落在名字的第几个字到第几个字（闭开）。
struct PinyinHit {
    start: usize,
    end: usize,
}

impl PinyinHit {
    fn tier(&self, name: &str, exact: u16, prefix: u16, contains: u16) -> u16 {
        if self.start != 0 {
            contains
        } else if self.end == name.chars().count() {
            exact
        } else {
            prefix
        }
    }
}

/// 索引把多音字的候选首字母相邻存放（姐姐 → jxzjxz）。用它排除不可能的
/// 查询，但不能直接找子串：那样 `jx` 能命中一个「姐」，`jj` 反而搜不到「姐姐」。
fn abbr_match(name: &str, abbr: &str, q: &str) -> Option<(u16, PinyinHit)> {
    let abbr = folded_field(abbr, q);
    let mut letters = abbr.bytes();
    if !q.bytes().all(|c| letters.any(|l| l == c)) {
        return None;
    }

    let len = q.chars().count();
    let total = name.chars().count();
    if len > total {
        return None;
    }
    let score = |hit: &PinyinHit| {
        hit.tier(name, SCORE_ABBR_EXACT, SCORE_ABBR_PREFIX, SCORE_ABBR_CONTAINS)
    };
    // 每个字恰好一个首字母时，缓存本身就是对齐的，不必再查字典。
    if abbr.chars().count() == total {
        let byte = abbr.find(q)?;
        let start = abbr[..byte].chars().count();
        let hit = PinyinHit { start, end: start + len };
        return Some((score(&hit), hit));
    }

    let mut fallback = None;
    for (start, (byte, _)) in name.char_indices().take(total - len + 1).enumerate() {
        let mut chars = name[byte..].chars();
        let mut alternate = false;
        let matched = q.chars().all(|want| {
            let Some(ch) = chars.next() else { return false };
            let Some(readings) = ch.to_pinyin_multi() else {
                return fold_latin(ch) == want;
            };
            let initial = readings.into_iter().position(|py| py.first_letter().starts_with(want));
            let Some(index) = initial else {
                return false;
            };
            alternate |= index != 0;
            true
        });
        if matched {
            let hit = PinyinHit { start, end: start + len };
            let tier = score(&hit);
            if !alternate {
                return Some((tier, hit));
            }
            // 别让开头的异读盖住后面的首选读音，高亮也应跟着最佳命中走。
            fallback.get_or_insert((tier - ALT_ABBR_PENALTY, hit));
        }
    }
    fallback
}

/// 逐字推进拼音匹配的「当前吃到查询的第几个字符」位图宽度上限。
/// 查询更长时直接放弃拼音这条路（那种长度基本只有字面命中才有意义）。
const PINYIN_MAX_QUERY: usize = 48;

/// 逐字全拼只处理 ASCII 查询。非汉字贡献它自己（小写、`ü`→`v`）。
fn for_each_reading(ch: char, primary_only: bool, f: &mut impl FnMut(&str)) {
    if let Some(multi) = ch.to_pinyin_multi() {
        for py in multi {
            f(py.plain());
            if primary_only {
                break;
            }
        }
        return;
    }
    let mut buf = [0u8; 4];
    f(fold_latin(ch).encode_utf8(&mut buf));
}

/// 一串字母出现过的字母集合（bit n = 第 n 个字母，小写后按 32 取模）。
fn letter_bits(s: &str) -> u32 {
    let mut m = 0u32;
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() {
            m |= 1u32 << ((b.to_ascii_lowercase() as u32) & 31);
        }
    }
    m
}

/// 查询从 `q[j..]` 起是否正好是读法 `r`；是则返回吃掉后的位置。
fn eat(q: &[u8], j: usize, r: &str) -> Option<usize> {
    if r.is_ascii() {
        return q[j..].starts_with(r.as_bytes()).then_some(j + r.len());
    }
    let mut k = j;
    for rc in r.chars() {
        if char::from(*q.get(k)?) != fold_latin(rc) {
            return None;
        }
        k += 1;
    }
    Some(k)
}

/// 连续整音节匹配。首选全拼已命中时只验证它是否对齐，不能借别处的异读提分。
fn pinyin_match(name: &str, query: &str, full: &str, primary_only: bool) -> Option<PinyinHit> {
    debug_assert!(!query.is_empty() && query.is_ascii() && !full.is_empty());
    let n = query.len();
    if n > PINYIN_MAX_QUERY {
        return None;
    }
    // 首选全拼已命中时无需预筛；否则必须把异读也算上，不能挡掉「乐」的 yue。
    if !primary_only {
        let want = letter_bits(query);
        let mut have = letter_bits(full);
        for ch in name.chars() {
            if want & !have == 0 {
                break;
            }
            if let Some(readings) = ch.to_pinyin_multi() {
                for py in readings.into_iter().skip(1) {
                    have |= letter_bits(py.plain());
                    if py.plain().contains('ü') {
                        have |= letter_bits("v");
                    }
                }
            }
        }
        if want & !have != 0 {
            return None;
        }
    }

    // bit j 表示已吃掉 j 个字母。相同进度只保留最早的起点，因此不会丢掉前缀，
    // 也不必再用第二套位图把前缀的所有读音重走一遍。bit 0 允许在当前字重新起步。
    let mut reach = 1u64;
    let mut starts = [0u16; PINYIN_MAX_QUERY + 1];
    let mut hit = None;
    for (i, ch) in name.chars().enumerate() {
        let mut next = 1u64;
        let mut next_start = [u16::MAX; PINYIN_MAX_QUERY + 1];
        next_start[0] = (i + 1) as u16;
        let mut prefix_pending = false;
        for_each_reading(ch, primary_only, &mut |r| {
            let mut bits = reach;
            while bits != 0 {
                let j = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if let Some(k) = eat(query.as_bytes(), j, r) {
                    next_start[k] = next_start[k].min(starts[j]);
                    if k < n {
                        next |= 1 << k;
                        prefix_pending |= starts[j] == 0;
                    }
                }
            }
        });
        reach = next;
        starts = next_start;
        if starts[n] != u16::MAX && (hit.is_none() || starts[n] == 0) {
            hit = Some(PinyinHit { start: starts[n] as usize, end: i + 1 });
        }
        // 一个异读已吃完时，另一条从首字出发的路径仍可能正好匹配整名。
        if hit.is_some() && !prefix_pending {
            break;
        }
    }
    hit
}

/// 非 ASCII 关键词或拼音缓存尚未就绪时直接查原名。
fn literal_tier(name: &str, q: &str) -> u16 {
    // 深搜每一条名字都要过这里。绝大多数名字里既没有大写字母也没有 `ü`，
    // 那种情况 `to_lowercase()` 只是白分配一份字符串（整盘五十万条 = 五十万次
    // 分配），直接拿原文匹配。
    let needs_fold = name.chars().any(|c| c.is_uppercase()) || name.contains('ü');
    if !needs_fold {
        return substring_tier(name, q);
    }
    substring_tier(&normalize_query(name), q)
}

/// 一次输入只做一次分词、大小写和 ü/v 归一化，不为每条索引记录分配查询串。
pub struct Query {
    words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        Self { words: text.split_whitespace().map(normalize_query).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// 深搜只对可能用到拼音的查询建字段。混合查询要逐词判断（例如「合集 yy」）。
    fn needs_pinyin(&self) -> bool {
        self.words.iter().any(|word| word.is_ascii() || word.bytes().any(|b| b.is_ascii_alphabetic()))
    }

    /// 所有词都得连续命中，取最弱一档。直接借用映射区里的名字和拼音。
    fn score_parts(&self, name: &str, abbr: &str, full: &str) -> Option<u16> {
        let mut worst = u16::MAX;
        for word in &self.words {
            let (tier, _) = word_match(name, abbr, full, word)?;
            worst = worst.min(tier);
        }
        (!self.is_empty()).then_some(worst)
    }

    pub fn score(&self, name: &str, fields: &PinyinFields) -> Option<u16> {
        self.score_parts(name, &fields.abbr, &fields.full)
    }

    fn score_parts_ranked(&self, name: &str, abbr: &str, full: &str, is_dir: bool) -> Option<u16> {
        self.score_parts(name, abbr, full).map(|s| s + rank_bonus(is_dir, name.chars().count()))
    }

    /// 主窗口、跳转和全局索引共用文件夹和短名加权。
    pub fn score_ranked(&self, name: &str, fields: &PinyinFields, is_dir: bool) -> Option<u16> {
        self.score_parts_ranked(name, &fields.abbr, &fields.full, is_dir)
    }

    fn highlight_ranges(&self, name: &str, fields: &PinyinFields) -> Vec<(usize, usize)> {
        let mut ranges = Vec::with_capacity(self.words.len());
        for word in &self.words {
            let Some((_, source)) = word_match(name, &fields.abbr, &fields.full, word) else {
                // 多词查询是 AND，未命中的条目（例如缓存未到时的兜底行）不部分高亮。
                return Vec::new();
            };
            let range = match source {
                MatchAt::Chars(hit) => Some((hit.start, hit.end)),
                MatchAt::Name => original_range(name, &normalize_query(name), word, |ch| {
                    ch.to_lowercase().count()
                }),
                MatchAt::Full => original_range(name, &folded_field(&fields.full, word), word, |ch| {
                    ch.to_pinyin_multi().map_or(1, |m| m.get(0).plain().chars().count())
                }),
            };
            if let Some(range) = range {
                ranges.push(range);
            }
        }
        // 直接合并相邻或重叠区间，不再拆成逐字下标后重新拼回去。
        ranges.sort_unstable();
        ranges.dedup_by(|next, prev| {
            if next.0 <= prev.1 {
                prev.1 = prev.1.max(next.1);
                true
            } else {
                false
            }
        });
        ranges
    }

    pub fn highlight_parts(&self, name: &str, fields: &PinyinFields) -> Vec<(String, bool)> {
        split_highlight(name, &self.highlight_ranges(name, fields))
    }
}

enum MatchAt {
    Name,
    Full,
    Chars(PinyinHit),
}

/// 打分与高亮共用同一次选路。按字命中时一并返回原文区间；原文和扁平全拼
/// 的反查只在渲染时做，避免遍历全盘索引时为每一条建立定位表。
fn word_match(name: &str, abbr: &str, full: &str, q: &str) -> Option<(u16, MatchAt)> {
    // 空字段表示后台缓存还没到，不能在界面线程现算，也不能拿空串查英文名。
    if full.is_empty() || !q.is_ascii() {
        let tier = literal_tier(name, q);
        if tier > 0 {
            return Some((tier, MatchAt::Name));
        }
        if full.is_empty() {
            return None;
        }
        return abbr_match(name, abbr, q).map(|(tier, hit)| (tier, MatchAt::Chars(hit)));
    }
    // full 包含首选读音和原有的拉丁片段。前缀、词首已经比整音节子串分高。
    if name.is_ascii() {
        let flat = substring_tier(full, q);
        return (flat > 0).then_some((flat, MatchAt::Full));
    }
    let full = folded_field(full, q);
    let flat = substring_tier(&full, q);
    if flat >= SCORE_PINYIN_CONTAINS {
        return Some((flat, MatchAt::Full));
    }
    if let Some(hit) = pinyin_match(name, q, &full, flat != 0) {
        let tier = if flat != 0 {
            SCORE_PINYIN_CONTAINS
        } else {
            // 首选全拼里没有这段，逐字匹配一定借用了异读（如音乐 → yinyue）。
            hit.tier(name, SCORE_ALT_EXACT, SCORE_ALT_PREFIX, SCORE_ALT_CONTAINS)
        };
        return Some((tier, MatchAt::Chars(hit)));
    }
    if flat > 0 {
        return Some((flat, MatchAt::Full));
    }
    abbr_match(name, abbr, q).map(|(tier, hit)| (tier, MatchAt::Chars(hit)))
}

/// 将全拼或小写原文中的连续命中映射到原名。一个原字符可能展开为整个音节，
/// 也可能在小写化时展开（İ → i + 组合点）。只走到命中结尾，无需建整张定位表。
fn original_range(
    name: &str,
    field: &str,
    word: &str,
    width: impl Fn(char) -> usize,
) -> Option<(usize, usize)> {
    let byte = field.find(word)?;
    if name.is_ascii() {
        return Some((byte, byte + word.len()));
    }
    let start = field[..byte].chars().count();
    let end = start + word.chars().count();
    let mut offset = 0;
    let mut first = None;
    for (i, ch) in name.chars().enumerate() {
        offset += width(ch);
        if offset > start {
            first.get_or_insert(i);
        }
        if offset >= end {
            return Some((first?, i + 1));
        }
    }
    None
}

/// 按高亮区间把 name 切成 (文本, 是否高亮) 片段;无命中时返回单段原文。
pub fn split_highlight(name: &str, ranges: &[(usize, usize)]) -> Vec<(String, bool)> {
    if ranges.is_empty() {
        return vec![(name.to_string(), false)];
    }
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    let mut cur_hl = false;
    let mut ri = 0usize;
    for (char_i, ch) in name.chars().enumerate() {
        while ri < ranges.len() && char_i >= ranges[ri].1 {
            ri += 1;
        }
        let in_hl = ri < ranges.len() && char_i >= ranges[ri].0 && char_i < ranges[ri].1;
        if in_hl != cur_hl && !cur.is_empty() {
            parts.push((std::mem::take(&mut cur), cur_hl));
        }
        cur_hl = in_hl;
        cur.push(ch);
    }
    if !cur.is_empty() {
        parts.push((cur, cur_hl));
    }
    parts
}

/// 索引、跳转历史和 Slint 平台都是进程单例。只重跑当前用例，在子进程里换
/// 配置、缓存和临时目录，既不读写用户历史，也不影响并行测试的环境变量。
#[cfg(test)]
pub(crate) fn isolated_test(run: impl FnOnce(&std::path::Path)) {
    use std::{env, fs, process, thread};
    const CHILD: &str = "ROVE_SEARCH_TEST_DIR";
    if let Some(dir) = env::var_os(CHILD) {
        run(std::path::Path::new(&dir));
        return;
    }
    let thread = thread::current();
    let test = thread.name().unwrap();
    let dir = env::temp_dir().join(format!("rove-{}-{}", process::id(), test.replace(':', "-")));
    fs::create_dir(&dir).unwrap();
    let output = process::Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, &dir)
        .env("APPDATA", &dir)
        .env("LOCALAPPDATA", &dir)
        .env("TEMP", &dir)
        .env("TMP", &dir)
        .output();
    fs::remove_dir_all(&dir).unwrap();
    let output = output.unwrap();
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "隔离测试失败：{test}\n{stdout}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched(name: &str, query: &str) -> bool {
        Query::new(query).score(name, &pinyin_fields(name)).is_some()
    }

    #[test]
    fn pinyin_fields_are_computed() {
        let f = pinyin_fields("网易云音乐");
        assert!(f.full.starts_with("wangyiyun"), "full={}", f.full);
        assert!(f.abbr.starts_with("wy"), "abbr={}", f.abbr);
    }

    /// 多音字：`full` 只存首选读音，其余读音必须照样能搜到（按字对齐整音节）。
    ///
    /// 真机 bug：`吖` 有 `ya` / `a` 两个读音，旧的全拼串是 `yaajingsizu`，
    /// 用户打 `yajin`（`ya` + 静的前半截）切不出来，搜 `yajing` 才出来。
    #[test]
    fn heteronym_readings_still_match() {
        assert!(matched("网易云音乐", "yinyue"), "音乐的「乐」读 yue");
        assert!(matched("网易云音乐", "yunyinyue"), "整音节对齐可以跨字");
        assert!(matched("吖静sizu", "yajin"), "ya + 静的前半截");
        assert!(matched("吖静sizu", "yajing"));
        assert!(matched("吖静sizu", "ajing"), "非首选读音也还在");
        // 一票否决的字母表也必须覆盖非首选读音：`乐` 的首选是 le。
        assert!(matched("乐", "yue"));
        assert!(matched("音乐", "yinyue"));
        let half = score_tiers_cmp("吖静sizu", "yajin");
        let whole = score_tiers_cmp("吖静sizu", "yajing");
        assert_eq!(half, whole, "现在两条都是前缀档（以前一整条根本搜不到）");
    }

    #[test]
    fn ascii_fast_path() {
        let f = pinyin_fields("Firefox");
        assert_eq!(&*f.full, "firefox");
        assert!(f.abbr.is_empty());
        assert_eq!(Query::new("Firefox").score("Firefox", &f), Some(SCORE_EXACT));
    }

    #[test]
    fn matches_latin_substring() {
        assert!(matched("Firefox", "fire"));
        assert!(!matched("Firefox", "zzzz"));
    }

    #[test]
    fn matches_full_pinyin() {
        assert!(matched("网易云音乐", "wangyiyun"));
        assert!(matched("网易云音乐", "wangyi"));
    }

    #[test]
    fn matches_abbr_pinyin() {
        assert!(matched("网易云音乐", "wyy"));
    }

    #[test]
    fn matches_typed_hanzi() {
        assert!(matched("网易云音乐", "音乐"));
    }

    #[test]
    fn case_insensitive() {
        assert!(matched("ReadMe.TXT", "readme"));
    }

    /// 用户报的真事：搜 `ziyan`，命中 `S【Customized】…Victoria-Say my name…`。
    /// 那种命中是模糊匹配顺着字符顺序**跳着**凑出来的（`z` 取自 Customized、
    /// `i`/`y`/`a`/`n` 散在后面），名字里根本没有连着的 `ziyan`。
    #[test]
    fn scattered_characters_do_not_match() {
        let noise = "S【Customized】“559”Victoria-Say my name（6June） Vertical.mp4";
        assert!(!matched(noise, "ziyan"), "跳着凑出来的命中不该算");
        // 连着的才认。
        assert!(matched("紫颜-小仙紫.mp4", "ziyan"));
        // 漏字的错字也不认了（以前 nucleo 会容错）。
        assert!(!matched("Documents", "Documnts"));
    }

    /// 用户自己用空格分词就是「放宽匹配」的唯一方式：`m 4` 命中 `mp4`，
    /// 因为每个词都**连续**出现（分别落在不同位置），而不是跳着凑。
    #[test]
    fn space_separated_words_match_independently() {
        assert!(matched("video.mp4", "m 4"));
        assert!(matched("视频合集 2024年03月.mp4", "合集 03"));
        assert!(!matched("video.mp4", "m 9"), "有一个词不出现就不算命中");
        // 每个词都得连着自己出现一次（单字母词天然连续，所以 `z y n` 是允许的
        // ——这正是用户想保留的用法），但词不出现就整条不算命中。
        assert!(matched("Customized Victoria my name.mp4", "z y n"));
        assert!(!matched("Customized Victoria my name.mp4", "z y q"));
    }

    /// 多词命中的高亮要覆盖每个词（打分说命中，高亮就得亮出来）。
    #[test]
    fn multi_word_query_highlights_every_word() {
        let p = parts("video.mp4", "m 4");
        let hl: String = p.iter().filter(|(_, h)| *h).map(|(t, _)| t.as_str()).collect();
        assert_eq!(hl, "m4");
        assert_eq!(parts("abcdef", "ef cd bc ab"), [("abcdef".into(), true)]);
        assert_eq!(parts("abcdef", "ab xyz"), [("abcdef".into(), false)]);
    }

    /// 多词命中取最弱的一档：有一个词只是勉强命中，整体就不该排前面。
    #[test]
    fn multi_word_takes_the_weakest_tier() {
        assert_eq!(score_tiers_cmp("abc-xyz.mp4", "abc xyz"), SCORE_WORD);
    }

    #[test]
    fn score_ranks_prefix_higher() {
        assert!(score_tiers_cmp("abcdef", "abc") > score_tiers_cmp("abcdef", "def"));
    }

    fn parts(name: &str, query: &str) -> Vec<(String, bool)> {
        Query::new(query).highlight_parts(name, &pinyin_fields(name))
    }

    #[test]
    fn highlight_latin_substring() {
        let p = parts("FirefoxSetup.exe", "fire");
        assert_eq!(p[0], ("Fire".to_string(), true));
        assert_eq!(p[1], ("foxSetup.exe".to_string(), false));
    }

    #[test]
    fn highlight_covers_whole_text() {
        let p = parts("FirefoxSetup.exe", "fire");
        let joined: String = p.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(joined, "FirefoxSetup.exe");
    }

    #[test]
    fn highlight_no_match_returns_plain() {
        let p = parts("Firefox", "zzzz");
        assert_eq!(p, vec![("Firefox".to_string(), false)]);
    }

    #[test]
    fn highlight_via_abbr_pinyin() {
        // 简拼 wyy 命中前三个字(简拼序列 w-y-y-y 的前三项)。
        let p = parts("网易云音乐", "wyy");
        assert_eq!(p, vec![("网易云".to_string(), true), ("音乐".to_string(), false)]);
    }

    #[test]
    fn highlight_via_full_pinyin() {
        // 全拼 wangyiyun 恰好覆盖 wang-yi-yun → "网易云"。
        let p = parts("网易云音乐", "wangyiyun");
        assert_eq!(p, vec![("网易云".to_string(), true), ("音乐".to_string(), false)]);
    }

    #[test]
    fn highlight_covers_all_chars_via_pinyin() {
        // 补全查询覆盖全部汉字。
        let p = parts("网易云音乐", "wangyiyunyinyue");
        assert_eq!(p, vec![("网易云音乐".to_string(), true)]);
    }

    #[test]
    fn highlight_partial_pinyin() {
        // 只命中前两个字的全拼。
        let p = parts("网易云音乐播放器", "wangyi");
        let hl: String = p.iter().filter(|(_, h)| *h).map(|(t, _)| t.as_str()).collect();
        assert_eq!(hl, "网易");
    }

    /// 以前这里依赖模糊匹配给 `Firefox` / `fx` 高亮出两个离散字符。现在
    /// 「跳着凑」整条路径都没了：`fx` 不再命中 `Firefox`（也不高亮）。
    #[test]
    fn discrete_characters_are_not_highlighted() {
        assert!(!matched("Firefox", "fx"));
        let p = parts("Firefox", "fx");
        assert!(p.iter().all(|(_, h)| !*h), "不该亮任何一个字");
    }

    /// 用户报的真事：在视频文件夹里搜 `bengugu`，满屏 mp4 噪音，
    /// 而真正同名的子文件夹被挤没了。
    ///
    /// 噪音是模糊匹配顺着全拼跳字拼出来的：`ben` 来自「本」、两个 `gu`
    /// 来自两个「菇」。子串匹配不会跨字拼凑，这一整类噪音直接消失。
    #[test]
    fn pinyin_noise_does_not_match() {
        let noise = "一只芸喵喵,桥本雅Miyabi-菇菇哩-,二心x-在幻梦中守护你~绝美.mp4";
        assert!(
            !matched(noise, "bengugu"),
            "跨字拼出来的拼音不该命中"
        );
        assert!(matched("bengugu", "bengugu"));
        assert!(matched("Bengugu-Genshin_Impact.mp4", "bengugu"));
    }

    #[test]
    fn score_tiers_are_ordered() {
        let sc = score_tiers_cmp;
        let exact = sc("bengugu", "bengugu");
        // 前缀命中后面紧跟分隔符（完整音节）多 30 分。
        let prefix = sc("bengugu-4k.mp4", "bengugu");
        // 前缀命中但后面还连着字母（半截音节），不加分。
        let prefix_glued = sc("benguguy.mp4", "bengugu");
        let word = sc("video-bengugu.mp4", "bengugu");
        let contains = sc("xbenguguy.mp4", "bengugu");
        // 拼音整音节（紫颜 = zi+yan，两个字）和扁平淡到半个音节（子压你 = `ziyan|i`）。
        let py_contains = sc("等春天过去-合肥银泰线下紫颜表演.mp4", "ziyan");
        let half = sc("大奶子压你身上.mp4", "ziyan");

        assert!(exact > prefix, "{exact} vs {prefix}");
        assert!(prefix > prefix_glued, "{prefix} vs {prefix_glued}");
        assert!(prefix_glued > word, "{prefix_glued} vs {word}");
        assert!(word > py_contains, "{word} vs {py_contains}");
        assert!(py_contains > contains, "{py_contains} vs {contains}");
        assert!(contains > SCORE_ABBR_EXACT, "字面 >= 简拼");
        assert_eq!(half, contains, "半个音节的就是普通子串档");
        assert!(py_contains > half, "整音节必须压过半个音节");
    }

    /// `full` 里只有 le，音乐的 yue 要靠逐字匹配。
    #[test]
    fn pinyin_spans_heteronyms() {
        assert!(matched("网易云音乐", "yinyue"));
        assert!(!matched("网易云音乐", "yinyuejishu"));
        assert_eq!(score_tiers_cmp("网易云音乐", "yinyue"), SCORE_ALT_CONTAINS);
    }

    fn score_tiers_cmp(name: &str, q: &str) -> u16 {
        Query::new(q).score(name, &pinyin_fields(name)).unwrap()
    }

    #[test]
    fn primary_spelling_outranks_alternate_readings_even_with_dir_bonus() {
        for (query, primary, alternate) in [
            ("xuxu", "春风徐徐吹过湖面.mp4", "姐姐"),
            ("xuxu", "archiveXUXU2026.txt", "姐姐"),
            ("chichi", "天气预报迟迟没更新.txt", "喜喜"),
            ("titi", "试题题库.pdf", "弟弟"),
            ("xujie", "合影里的徐姐.jpg", "姐姐"),
            ("xu", "会议记录里有徐老师.txt", "姐"),
            ("xx", "春风徐徐吹过湖面.mp4", "姐姐"),
            ("xuxu mp4", "春风徐徐吹过湖面.mp4", "姐姐.mp4"),
        ] {
            let q = Query::new(query);
            let ranked = |name, dir| q.score_ranked(name, &pinyin_fields(name), dir).unwrap();
            let good = ranked(primary, false);
            let weak = ranked(alternate, true);
            assert!(good > weak, "{query}: {primary} ({good}) 应排在 {alternate} ({weak}) 前面");
        }
    }

    #[test]
    fn alternate_readings_are_still_searchable_and_highlighted() {
        for (query, name) in [
            ("yinyue", "音乐"),
            ("chongqing", "重庆"),
            ("yinhang", "银行"),
            ("lvyouyinyue", "旅游音乐"),
        ] {
            assert!(matched(name, query));
            assert_eq!(parts(name, query), [(name.to_owned(), true)]);
        }
    }

    #[test]
    fn longer_alternate_alignment_can_complete_the_name() {
        // 和有 he / hu / huo 等读法。不能刚匹配到 huo 就错过 hu + o。
        assert_eq!(score_tiers_cmp("和O", "huo"), SCORE_ALT_EXACT);
        assert_eq!(parts("和O", "huo"), [("和O".into(), true)]);
    }

    #[test]
    fn umlaut_in_literal_text_also_folds_in_initials() {
        for (name, query) in [("Ü姐姐", "vjj"), ("ü徐徐", "Üxx")] {
            assert!(matched(name, query));
            assert_eq!(parts(name, query), [(name.to_owned(), true)]);
        }
        let old = PinyinFields { full: "Üjiejie".into(), abbr: "Üjxzjxz".into() };
        for word in ["vjj", "vjieji"] {
            let q = Query::new(word);
            assert!(q.score("Ü姐姐", &old).is_some());
            assert_eq!(q.highlight_ranges("Ü姐姐", &old), [(0, 3)]);
        }
    }

    #[test]
    fn aligned_match_respects_query_limit_without_losing_flat_matches() {
        let name = "乐".repeat(PINYIN_MAX_QUERY / 3);
        let word = "yue".repeat(PINYIN_MAX_QUERY / 3);
        assert_eq!(score_tiers_cmp(&name, &word), SCORE_ALT_EXACT);
        assert_eq!(parts(&name, &word), [(name.clone(), true)]);
        assert!(!matched(&format!("{name}a"), &format!("{word}a")));
        assert!(matched(&"乐".repeat(25), &"le".repeat(25)));
    }

    #[test]
    fn primary_spelling_wins_within_one_name() {
        let name = "姐姐和徐徐";
        assert_eq!(score_tiers_cmp(name, "xuxu"), SCORE_PINYIN_CONTAINS);
        assert_eq!(parts(name, "xuxu"), [("姐姐和".into(), false), ("徐徐".into(), true)]);
        assert_eq!(parts("姐姐", "jiejie"), [("姐姐".into(), true)]);
    }

    #[test]
    fn highlight_follows_the_scored_prefix_even_with_a_literal_suffix() {
        let name = "徐徐-XuXu";
        assert_eq!(score_tiers_cmp(name, "xuxu"), SCORE_PREFIX + SCORE_BOUNDARY);
        assert_eq!(parts(name, "xuxu"), [("徐徐".into(), true), ("-XuXu".into(), false)]);
    }

    #[test]
    fn literal_highlight_uses_original_positions_after_case_expansion() {
        assert_eq!(parts("İ徐徐.txt", "徐徐"), [
            ("İ".into(), false), ("徐徐".into(), true), (".txt".into(), false),
        ]);
    }

    #[test]
    fn initials_consume_one_letter_per_character() {
        // 现有索引把每个字的全部首字母并排存下：姐 → jxz，乐 → ly。
        assert_eq!(pinyin_fields("姐姐").abbr.as_ref(), "jxzjxz");
        for (name, q) in [("姐", "jx"), ("姐姐", "jxz"), ("乐", "ly"), ("音乐", "yly")] {
            assert!(!matched(name, q), "{name} 不应命中 {q}");
            assert_eq!(parts(name, q), [(name.to_owned(), false)]);
        }
        for (name, q) in [("姐姐", "jj"), ("网易云音乐", "wyyyy"), ("重庆", "cq"), ("银行", "yh")] {
            assert!(matched(name, q), "{name} 应能搜到 {q}");
            assert_eq!(parts(name, q), [(name.to_owned(), true)]);
        }
        assert_eq!(parts("姐姐和徐徐", "xx"), [("姐姐和".into(), false), ("徐徐".into(), true)]);
        assert_eq!(parts("《姐姐》", " JJ "), [("《".into(), false), ("姐姐".into(), true), ("》".into(), false)]);
    }

    /// 打分走了「全拼扁平串的子串」这条路时，高亮也必须能标出来。
    /// `leiyin` 命中「雷颖(`leiying`)」是停在字中间的前缀命中。
    #[test]
    fn highlight_matches_flat_pinyin_prefix() {
        let p = parts("雷颖_1.mp4", "leiyin");
        let hl: String = p.iter().filter(|(_, h)| *h).map(|(t, _)| t.as_str()).collect();
        assert_eq!(hl, "雷颖", "全拼前缀命中没有高亮：{p:?}");
    }

    /// 名字里的多字节符号会让高亮错位。
    ///
    /// `field.find()` 给的是字节偏移，定位表是按字符位置建的：名字里带
    /// `“”···@` 这类多字节符号时，映射整体后移，实测搜 `ziyan-` 会亮到
    /// `紫颜-小`（多亮一个「小」）或者只亮 `紫颜`（漏掉「-」）。
    #[test]
    fn highlight_flat_pinyin_after_multibyte_symbols() {
        let cases = [
            (
                "晓丹小仙女儿-“她们3个就这样在我心里转圈圈...”@紫颜-小仙紫 @顾三73.mp4",
                "紫颜-",
            ),
            (
                "顾三73,晓丹小仙女儿,紫颜-小仙紫恋心|玥现世电台-小仙女能有什么坏心思？只想陪你过节啦.mp4",
                "紫颜-",
            ),
            ("夜喵w,十元酱少女,晓丹小仙女儿,紫颜-小仙紫,姜生花.mp4", "紫颜-"),
            (
                "乌镇bilibili次元千杯舞乐会——《寄明月》紫颜-小仙紫&晓丹小仙女儿.mp4",
                "紫颜-",
            ),
        ];
        for (name, want) in cases {
            let p = parts(name, "ziyan-");
            let hl: String = p.iter().filter(|(_, h)| *h).map(|(t, _)| t.as_str()).collect();
            assert_eq!(hl, want, "{name:?} 的高亮错位：{p:?}");
        }
    }

    /// 真机那张列表：搜 `ziyan`，名字里**含「紫颜」**的条目被 `子压你`、
    /// `子様` 这类「拼音只凑到半截」的条目挤到后面。
    ///
    /// 现在含「紫颜」的走拼音整音节档（500，或词首 550），`子压你`（`ziyan|i`）、
    /// `子様`（`ziyan|g`）停在字面子串档（420）。
    #[test]
    fn aligned_pinyin_beats_half_syllable_in_real_list() {
        let ziyan_rows = [
            "顾三73,晓丹小仙女儿,紫颜-小仙紫-“勾魂摄魄而已... 公子，可要当心了”.mp4",
            "等春天过去-合肥银泰线下紫颜表演.mp4",
            "打BUG的杰-终于看到紫颜老师的现场舞蹈啦，还是我喜欢的《落花情》.mp4",
        ];
        let half_rows = [
            "2048.cc-大奶子压你身上.mp4",
            "#NIKKE #NIKKE夏2026 王子様、こっちに見てください 🙄 [esrXGP_OI2A].webm",
            "どう？ 王子様はどっちが好み？ ✨#NIKKE#NIKKE夏2026 [YL3BozmHAgw].webm",
            "踊りを楽しみましょう、王子様。 🙂✨#NIKKE#NIKKE夏2026 [IdDWj_z9ny0].webm",
        ];
        let query = Query::new("ziyan");
        let mut scored: Vec<(u16, &str)> = Vec::new();
        for name in ziyan_rows.iter().chain(half_rows.iter()) {
            let f = pinyin_fields(name);
            let s = query.score_ranked(name, &f, false).unwrap_or(0);
            scored.push((s, name));
        }
        let min_ziyan = ziyan_rows
            .iter()
            .map(|n| scored.iter().find(|(_, x)| x == n).unwrap().0)
            .min()
            .unwrap();
        let max_half = half_rows
            .iter()
            .map(|n| scored.iter().find(|(_, x)| x == n).unwrap().0)
            .max()
            .unwrap();
        assert!(
            min_ziyan > max_half,
            "含「紫颜」的最低分 {min_ziyan} 应当高于拼音半截的最高分 {max_half}"
        );
    }

    /// 字面档的「免小写化」快路径不能改变结果（大小写、ü≡v 都要照旧）。
    #[test]
    fn literal_tier_fast_path_matches_slow_path() {
        let cases = [
            ("紫颜-小仙紫.mp4", "紫颜"),
            ("Video-Bengugu.mp4", "bengugu"),
            ("Über-übel.mp4", "vber"),
            ("über.mp4", "uber"),
            ("plain-lower.mp4", "plain"),
        ];
        for (name, q) in cases {
            let lower = name.to_lowercase();
            let folded = lower.replace('ü', "v");
            assert_eq!(
                literal_tier(name, q),
                substring_tier(&folded, q),
                "{name} / {q}"
            );
        }
    }

    /// 拼音前缀命中要区分「完整音节」和「切在半个音节上」。
    ///
    /// 真机：搜 `ziyan` 时「子様」（`ziyang`）排到了「紫颜」（`ziyan-…`）前面——
    /// 两者同在前缀档（700），只能靠名字长短决胜负，短名就赢了。现在命中后面
    /// 紧跟分隔符的（完整音节）多 30 分，`紫颜` 稳定在 `子様` 之前。
    #[test]
    fn prefix_ending_on_boundary_beats_mid_syllable() {
        let sc = |n: &str, q: &str| score_tiers_cmp(n, q);
        let ziyan_short = sc("紫颜-小仙紫.mp4", "ziyan");
        let ziyan_long = sc(
            "紫颜-小仙紫,姜生花_破晓序列手游-今时今日，神仙当OL也是要加班的.mp4",
            "ziyan",
        );
        let ziyang = sc("子様.mp4", "ziyan");
        assert!(ziyan_short > ziyang, "紫颜 {ziyan_short} 应高于 子様 {ziyang}");
        assert!(ziyan_long > ziyang, "长名紫颜 {ziyan_long} 也要高于 子様 {ziyang}");
        // 断在半个音节上的仍然是前缀档（只是没加分），不该掉到词首/子串档。
        assert!(ziyang >= SCORE_PREFIX, "子様 仍在 {ziyang} 前缀档");
        // 精确命中（整串相等）依然最高，加分不会串档。
        assert!(sc("ziyan", "ziyan") > SCORE_PREFIX + SCORE_BOUNDARY);
        // 带扩展名的照样是「分隔符边界」加分，710 档不到 900 档。
        assert_eq!(sc("ziyan.mp4", "ziyan"), SCORE_PREFIX + SCORE_BOUNDARY);
    }

    /// 不变量：**能命中就必须能高亮**。
    ///
    /// 打分和高亮共用命中来源，反查也应覆盖每种命中方式。
    #[test]
    fn every_hit_path_has_highlight() {
        let names = [
            "雷颖_1.mp4",
            "雷音_1.mp4",
            "雷颖.mp4",
            "bengugu",
            "Bengugu-Genshin_Impact_Inazuma_Boom_4K.mp4",
            "一只芸喵喵,桥本雅Miyabi-菇菇哩-,二心x-在幻梦中守护你~绝美.mp4",
            "北北miya-难以忘怀的白月光-You're Pitiful.mp4",
            "FirefoxSetup.exe",
            "网易云音乐播放器.exe",
            "其他素材-0-1.mp4",
            "Documents.docx",
            "吖静sizu",
        ];
        let queries = [
            "leiyin", "lei", "bengugu", "BENGU", "miya", "fire", "wyy", "yinyue",
            "音乐", "雷", "mp4", "素材", "documnts", "setup",
            // 多音字后面的半截音节（真机 bug：yajin 搜不到 吖静sizu）。
            "yajin", "yajing", "ajing",
        ];
        for name in names {
            let f = pinyin_fields(name);
            for q in queries {
                let query = Query::new(q);
                let Some(score) = query.score(name, &f) else {
                    continue;
                };
                let ranges = query.highlight_ranges(name, &f);
                assert!(
                    !ranges.is_empty(),
                    "{name:?} 命中 {q:?}（分数 {score}）却没有高亮区间"
                );
            }
        }
    }

    #[test]
    fn dir_name_beats_file_on_tie() {
        // 同分时文件夹赢：靠的是 rank_bonus，而不是比较名字。
        let q = Query::new("bengugu");
        let f = pinyin_fields("bengugu");
        let dir = q.score_ranked("bengugu", &f, true).unwrap();
        let file = q.score_ranked("bengugu", &f, false).unwrap();
        assert!(dir > file);
    }

    #[test]
    fn parse_drive_prefix_works() {
        assert_eq!(parse_drive_prefix("c: videos"), (Some('C'), "videos"));
        assert_eq!(parse_drive_prefix("C:\\videos"), (Some('C'), "videos"));
        assert_eq!(parse_drive_prefix("d:videos"), (Some('D'), "videos"));
        assert_eq!(parse_drive_prefix("c:"), (Some('C'), ""));
        assert_eq!(parse_drive_prefix("c:\\"), (Some('C'), ""));
        assert_eq!(parse_drive_prefix("videos"), (None, "videos"));
    }
}

/// 解析查询词中的盘符限定前缀，支持 "c: videos"、"c:videos"、"c:\\videos"、"c:"。
/// 返回 (盘符大写, 剥离盘符后的纯净关键词)。
pub fn parse_drive_prefix(query: &str) -> (Option<char>, &str) {
    let trimmed = query.trim_start();
    let mut chars = trimmed.chars();
    if let Some(drive) = chars.next() {
        if drive.is_ascii_alphabetic() && chars.next() == Some(':') {
            let rest = &trimmed[drive.len_utf8() + 1..];
            let clean = rest.trim_start_matches(|c| c == '\\' || c == '/').trim_start();
            return (Some(drive.to_ascii_uppercase()), clean);
        }
    }
    (None, trimmed)
}

pub mod filter;
pub mod delta_log;
pub mod elevated;
pub mod service;
pub mod usn;
pub mod watch;
pub mod index;
pub mod index_builder;
pub mod mapfile;
pub mod mft;
pub mod jump;
