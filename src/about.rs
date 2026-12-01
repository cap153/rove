//! 关于页的数据：版本 / 构建号 / 更新日志 / 开源许可。
//!
//! 更新日志的来源见 `build.rs`：当前版本由 git 历史现算，已发布版本读
//! `docs/releases/<版本>.md`。这里只负责把 markdown 拆成关于页能直接渲染的
//! 行（一条一行，带类型徽章），不做富文本。

use crate::app::i18n;

// BUILD_ID / CURRENT_NOTES / RELEASED_NOTES 由 build.rs 生成。
include!(concat!(env!("OUT_DIR"), "/release_notes.rs"));

/// 当前版本（`Cargo.toml` 的 version）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Lucide 图标的许可全文（ISC + 源自 Feather 的 MIT 段落）。
const LUCIDE_LICENSE: &str = include_str!("../assets/menu-icons/LICENSE.txt");

/// 条目类型：决定徽章文案与配色。
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Tag {
    New,
    Setting,
    Improved,
    Fixed,
}

impl Tag {
    /// 从行首的 `[标签]` 认类型（中英两套写法都认）。返回类型和剥掉标签后的正文。
    fn take(line: &str) -> (Option<Tag>, String) {
        if !line.starts_with('[') {
            return (None, line.to_string());
        }
        let Some(close) = line.find(']') else {
            return (None, line.to_string());
        };
        let name = &line[1..close];
        let tag = match name {
            "新功能" | "New" => Some(Tag::New),
            "新设置" | "Setting" => Some(Tag::Setting),
            "改进" | "Improved" => Some(Tag::Improved),
            "修复" | "Fixed" => Some(Tag::Fixed),
            _ => None,
        };
        match tag {
            Some(tag) => (Some(tag), line[close + 1..].trim_start().to_string()),
            None => (None, line.to_string()),
        }
    }

    /// 徽章文案（跟随界面语言）。
    pub fn label(self, lang: &str) -> String {
        let key = match self {
            Tag::New => "新功能",
            Tag::Setting => "新设置",
            Tag::Improved => "改进",
            Tag::Fixed => "修复",
        };
        i18n::text(lang, key).to_string()
    }
}

/// 一行里的一段：`link` 非空表示这段文字是链接。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Segment {
    pub text: String,
    pub link: Option<String>,
}

/// 表格里的一个单元格。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Cell {
    pub text: String,
    /// 单元格里的 markdown 链接（`[rove.exe](https://…)`），点一下开浏览器。
    pub link: Option<String>,
    /// 这一列的文字宽度权重（中日韩算 2、其余算 1）。界面按权重分列宽，
    /// 各列宽度就跟着内容走，不会出现「每列等宽、内容短的那列留一大片空白」。
    pub weight: i32,
}

/// 估算一段文字的渲染宽度（px）：中日韩字符按 1 个字号、其余按 0.52 个字号。
pub fn estimate_px(text: &str, font_px: f32) -> f32 {
    text.chars()
        .map(|c| if c.is_ascii() { font_px * 0.52 } else { font_px })
        .sum()
}

/// 文字宽度权重：中日韩字符占两格，其余占一格。
pub fn text_weight(text: &str) -> i32 {
    text.chars()
        .map(|c| {
            let wide = matches!(c as u32,
                0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 |
                0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6);
            if wide { 2 } else { 1 }
        })
        .sum()
}

/// 一条更新日志（普通行或表格行）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Item {
    pub tag: Option<Tag>,
    /// 纯文本（剥掉 markdown 标记），复制到剪贴板用。
    pub text: String,
    /// 行内分段：链接单独成段，界面只把链接那几段画成链接色并给悬停反馈。
    ///
    /// 不用 Slint 的 `StyledText`：它会把「含链接的整段」都按链接色画（我们实测
    /// 整行变主题色），而这里要的是只有 `rove.exe` 变蓝、其余保持正文色。
    pub segments: Vec<Segment>,
    /// 整行是个链接时的地址（`[rove.exe](…)`），界面据此把文字画成链接色并可点。
    pub link: Option<String>,
    /// 非空 = 这一行是 markdown 表格的一行（这时 `text` 不用）。
    pub cells: Vec<Cell>,
}

impl Item {
    /// 这一行能点击的链接：整行是链接时取 `link`，否则取第一个行内链接。
    ///
    /// 界面用「整行一个命中区 + 按 x 判断落在哪一段」来做悬停/点击，
    /// 因为给每一段单独铺 TouchArea 时，文字宽度一变命中区就跟视觉错位
    /// （表现为「鼠标停在链接上不高亮，动一下才高亮」）。
    pub fn line_link(&self) -> Option<String> {
        self.link
            .clone()
            .or_else(|| self.segments.iter().find_map(|s| s.link.clone()))
    }

    /// 行内是否有链接。有链接的行必须按段画，没有的行走单个可换行的 `Text`。
    pub fn has_link(&self) -> bool {
        self.segments.iter().any(|s| s.link.is_some())
    }

    /// 徽章文案，没有类型时为空串（界面据此不画徽章）。
    pub fn badge(&self, lang: &str) -> String {
        self.tag.map(|t| t.label(lang)).unwrap_or_default()
    }
}

/// 一个版本的更新日志。
#[derive(Clone, Debug)]
pub struct Note {
    pub version: String,
    /// 正在运行的这一版（界面上高亮）。
    pub current: bool,
    pub items: Vec<Item>,
}

/// 当前版本 + 已发布版本（新的在前）。
pub fn notes() -> Vec<Note> {
    let mut out = Vec::new();
    let current_items = parse(CURRENT_NOTES);
    if !current_items.is_empty() {
        out.push(Note {
            version: VERSION.to_string(),
            current: true,
            items: current_items,
        });
    }
    for (version, text) in RELEASED_NOTES {
        let items = parse(text);
        if items.is_empty() {
            continue;
        }
        out.push(Note {
            version: (*version).to_string(),
            current: *version == VERSION,
            items,
        });
    }
    out
}

/// 构建号（`时间 · 短哈希`），取不到时为空。
pub fn build_id() -> &'static str {
    BUILD_ID
}

/// 第三方组件（名称，许可）。只列真正随 exe 分发的、需要声明的东西。
///
/// 文案跟随界面语言 —— 英文界面上出现「商业许可」这种中文会显得很随意。
pub fn components(lang: &str) -> [(String, String); 3] {
    let zh = i18n::is_chinese(lang);
    if zh {
        [
            ("Slint".to_string(), "GPL-3.0-only / 商业许可".to_string()),
            ("Lucide 图标".to_string(), "ISC（部分源自 Feather，MIT）".to_string()),
            ("windows-rs".to_string(), "MIT / Apache-2.0".to_string()),
        ]
    } else {
        [
            ("Slint".to_string(), "GPL-3.0-only / commercial".to_string()),
            ("Lucide icons".to_string(), "ISC (partly derived from Feather, MIT)".to_string()),
            ("windows-rs".to_string(), "MIT / Apache-2.0".to_string()),
        ]
    }
}

/// 开源许可全文（Lucide 图标）。
pub fn license_text() -> &'static str {
    LUCIDE_LICENSE
}

/// 「复制」按钮塞进剪贴板的整页文本：版本、构建、更新日志、许可。
pub fn clipboard_text(lang: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("Rove {VERSION}\n"));
    if !BUILD_ID.is_empty() {
        out.push_str(&format!("{}: {BUILD_ID}\n", i18n::text(lang, "构建")));
    }
    for note in notes() {
        out.push_str(&format!("\n{}\n", note.version));
        for item in note.items {
            if !item.cells.is_empty() {
                let line: Vec<&str> = item.cells.iter().map(|c| c.text.as_str()).collect();
                out.push_str(&format!("- {}\n", line.join(" · ")));
                continue;
            }
            let badge = item.badge(lang);
            if badge.is_empty() {
                out.push_str(&format!("- {}\n", item.text));
            } else {
                out.push_str(&format!("- [{badge}] {}\n", item.text));
            }
        }
    }
    out.push_str(&format!("\n{}:\n", i18n::text(lang, "开源许可")));
    out.push_str(LUCIDE_LICENSE);
    out
}

/// markdown → 条目列表。只认行级结构：`- ` 列表项、`#` 标题（丢弃）、
/// 其余非空行当普通条目。`**粗体**`、反引号、`[文字](链接)` 做最简剥离。
pub(crate) fn parse(markdown: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut table: Vec<Vec<Cell>> = Vec::new();
    for line in markdown.lines() {
        let line = line.trim();
        // 标题、图片、HTML 注释、水平分隔线跳过。
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("![")
            || line.starts_with("<!--")
            || line.chars().all(|c| matches!(c, '-' | ':' | '*' | '_'))
        {
            flush_table(&mut items, &mut table);
            continue;
        }
        // markdown 表格：`|a|b|` 连续若干行，第二行是 `| --- | --- |` 分隔行。
        if line.starts_with('|') {
            if is_table_separator(line) {
                continue;
            }
            table.push(line.trim_matches('|').split('|').map(|cell| parse_cell(cell)).collect());
            continue;
        }
        flush_table(&mut items, &mut table);

        let body = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
            .unwrap_or(line);
        let (tag, text) = Tag::take(body);
        let link = first_link(&text);
        let segments = split_segments(&text);
        let text = strip_inline(&text);
        if text.is_empty() {
            continue;
        }
        items.push(Item {
            tag,
            text,
            segments,
            link,
            cells: Vec::new(),
        });
    }
    flush_table(&mut items, &mut table);
    items
}

/// 按估算宽度手动折行（插 `\n`）。
///
/// Slint 的 `wrap: word-wrap` 对中文不生效（`char-wrap` 只有 Qt / 软件渲染器支持），
/// 中英混排的长句会被当成一个超长的词、整行顶出容器。所以宽度由我们自己算：
/// 中日韩字符按 1 个字号宽、其余按 0.52 个字号宽估，超宽就在最近的断点换行。
pub fn wrap_px(text: &str, px: f32, font_px: f32) -> String {
    if px <= font_px || text.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    // `cur` 里最近一个可以断行的位置（字节下标）：空格之后、或任意非 ASCII 字之后
    let mut last_break: Option<usize> = None;
    for c in text.chars() {
        if c == '\n' {
            out.push_str(&cur);
            out.push('\n');
            cur.clear();
            cur_w = 0.0;
            last_break = None;
            continue;
        }
        let w = if c.is_ascii() { font_px * 0.52 } else { font_px };
        if cur_w + w > px && !cur.is_empty() {
            match last_break {
                Some(at) if at > 0 => {
                    out.push_str(&cur[..at]);
                    out.push('\n');
                    let rest = cur[at..].trim_start().to_string();
                    cur = rest;
                    cur_w = cur.chars().map(|c| if c.is_ascii() { font_px * 0.52 } else { font_px }).sum();
                    last_break = None;
                }
                _ => {
                    out.push_str(&cur);
                    out.push('\n');
                    cur.clear();
                    cur_w = 0.0;
                    last_break = None;
                }
            }
        }
        cur.push(c);
        cur_w += w;
        if c == ' ' || !c.is_ascii() {
            last_break = Some(cur.len());
        }
    }
    out.push_str(&cur);
    out
}

/// `文字[链接](url)文字` → 三段；没有链接时只有一段。
fn split_segments(line: &str) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut text = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else { break };
        let Some(end) = rest[close + 2..].find(')').map(|i| close + 2 + i) else { break };
        let label = &rest[open + 1..close];
        let url = &rest[close + 2..end];
        text.push_str(&rest[..open]);
        if url.starts_with("http://") || url.starts_with("https://") {
            if !text.is_empty() {
                out.push(Segment { text: strip_inline(&text), link: None });
                text.clear();
            }
            out.push(Segment { text: strip_inline(label), link: Some(url.to_string()) });
        } else {
            text.push_str(label);
        }
        rest = &rest[end + 1..];
    }
    text.push_str(rest);
    if !text.is_empty() {
        out.push(Segment { text: strip_inline(&text), link: None });
    }
    out.retain(|s| !s.text.is_empty());
    out
}

/// 把攒起来的表格行收进结果（表头也是普通行，界面上一样画）。
///
/// 整行的链接取「第一个带链接的单元格」：表格里点哪都是开那一个地址 —— 界面上
/// 一行只做一次命中区，比给每个单元格单独铺 TouchArea 简单得多。
fn flush_table(items: &mut Vec<Item>, table: &mut Vec<Vec<Cell>>) {
    if table.is_empty() {
        return;
    }
    // 列宽按整张表的「每列最大文字长度」定，不是每行各算各的 —— 否则列对不齐。
    let cols = table.iter().map(|row| row.len()).max().unwrap_or(0);
    let mut weights = vec![1_i32; cols];
    for row in table.iter() {
        for (i, cell) in row.iter().enumerate() {
            weights[i] = weights[i].max(cell.weight);
        }
    }
    for mut cells in table.drain(..) {
        let link = cells.iter().find_map(|cell| cell.link.clone());
        for (i, cell) in cells.iter_mut().enumerate() {
            cell.weight = weights[i];
        }
        items.push(Item {
            tag: None,
            text: String::new(),
            segments: Vec::new(),
            link,
            cells,
        });
    }
}

fn is_table_separator(line: &str) -> bool {
    let inner = line.trim_matches('|');
    !inner.is_empty()
        && inner
            .split('|')
            .all(|cell| cell.trim().chars().all(|c| matches!(c, '-' | ':' | ' ')))
}

fn parse_cell(raw: &str) -> Cell {
    let link = first_link(raw);
    let text = strip_inline(raw);
    Cell { weight: text_weight(&text), text, link }
}

/// 一行里第一个 markdown 链接的地址（没有就 None）。
fn first_link(line: &str) -> Option<String> {
    let start = line.find("](")?;
    let rest = &line[start + 2..];
    let end = rest.find(')')?;
    let url = &rest[..end];
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url.to_string())
    } else {
        None
    }
}

/// 去 markdown 行内标记：`**`/`*`、反引号，`[文字](链接)` 只留文字。
fn strip_inline(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        let ch = line[i..].chars().next().unwrap();
        match ch {
            '*' | '`' => i += ch.len_utf8(),
            '[' => {
                let rest = &line[i + 1..];
                if let Some(close) = rest.find("](") {
                    if let Some(end) = rest[close + 2..].find(')') {
                        out.push_str(&rest[..close]);
                        // 跳过 `[文字](链接)` 整段。
                        i += 1 + close + 2 + end + 1;
                        continue;
                    }
                }
                out.push(ch);
                i += 1;
            }
            _ => {
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod wrap_tests {
    use super::{text_weight, wrap_px};

    #[test]
    fn cjk_line_breaks_by_char() {
        let out = wrap_px("中文测试中文测试中文测试", 40.0, 12.0);
        assert!(out.contains('\n'), "应当折行：{out}");
        assert!(out.lines().all(|l| l.chars().count() <= 4));
    }

    #[test]
    fn ascii_words_are_not_split() {
        let out = wrap_px("alpha beta gamma", 100.0, 12.0);
        assert!(out.lines().all(|l| !l.starts_with(' ') && !l.ends_with(' ')), "{out}");
        assert!(out.lines().count() >= 1);
    }

    #[test]
    fn cjk_is_wider_than_ascii() {
        assert_eq!(text_weight("rove.exe"), 8);
        assert_eq!(text_weight("修复"), 4);
    }

    #[test]
    fn short_text_is_untouched() {
        assert_eq!(wrap_px("修复", 400.0, 12.0), "修复");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tagged_bullets() {
        let items = parse("- [修复] 拖拽不跟手\n- 没有标签的一条\n");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].tag, Some(Tag::Fixed));
        assert_eq!(items[0].text, "拖拽不跟手");
        assert_eq!(items[1].tag, None);
        assert_eq!(items[1].text, "没有标签的一条");
    }

    #[test]
    fn parses_tables_into_rows() {
        let items = parse("| 文件 | 说明 |\n| - | - |\n| [rove.exe](https://x/y) | 默认推荐 |\n---\n- [修复] 真的改动\n");
        assert_eq!(items.len(), 3);
        // 表头也是一行，单元格对齐画出来
        assert_eq!(items[0].cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["文件", "说明"]);
        assert_eq!(items[1].cells[0].text, "rove.exe");
        assert_eq!(items[1].cells[0].link.as_deref(), Some("https://x/y"));
        assert_eq!(items[2].text, "真的改动");
        assert!(items[2].cells.is_empty());
        // 分隔行不进结果
        assert!(items.iter().all(|i| !i.cells.iter().any(|c| c.text.contains("---"))));
    }

    #[test]
    fn keeps_links_clickable() {
        let items = parse("点击蓝色的[rove.exe](https://github.com/cap153/rove/releases/download/v0.1.4/rove.exe)即可下载\n");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "点击蓝色的rove.exe即可下载");
        assert_eq!(
            items[0].link.as_deref(),
            Some("https://github.com/cap153/rove/releases/download/v0.1.4/rove.exe")
        );
    }

    #[test]
    fn relative_links_are_not_clickable() {
        let items = parse("- 见[文档](docs/x.md)\n");
        assert!(items[0].link.is_none());
    }

    #[test]
    fn strips_markdown_noise() {
        let items = parse("- **加粗**和`代码`，还有[链接](https://x.y/z)结尾\n# 标题不要\n");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "加粗和代码，还有链接结尾");
    }

    #[test]
    fn version_is_semver_ish() {
        assert!(VERSION.split('.').count() >= 2);
        assert!(VERSION.split('.').all(|p| p.parse::<u32>().is_ok()));
    }

    #[test]
    fn notes_carry_no_empty_items() {
        for note in notes() {
            assert!(!note.items.is_empty(), "版本 {} 的日志是空的", note.version);
            for item in note.items {
                // 表格行没有 `text`，内容在 `cells` 里。
                if item.cells.is_empty() {
                    assert!(!item.text.trim().is_empty());
                } else {
                    assert!(!item.cells.is_empty());
                }
            }
        }
    }

    #[test]
    fn current_note_is_marked_once() {
        let notes = notes();
        assert!(notes.iter().filter(|n| n.current).count() <= 1);
    }
}
