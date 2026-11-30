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
#[derive(Clone, Copy, PartialEq, Debug)]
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

/// 一条更新日志。
#[derive(Clone, Debug)]
pub struct Item {
    pub tag: Option<Tag>,
    pub text: String,
}

impl Item {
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
fn parse(markdown: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for line in markdown.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("![") || line.starts_with("<!--") {
            continue;
        }
        let body = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
            .unwrap_or(line);
        let (tag, text) = Tag::take(body);
        let text = strip_inline(&text);
        if text.is_empty() {
            continue;
        }
        items.push(Item { tag, text });
    }
    items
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
                assert!(!item.text.trim().is_empty());
            }
        }
    }

    #[test]
    fn current_note_is_marked_once() {
        let notes = notes();
        assert!(notes.iter().filter(|n| n.current).count() <= 1);
    }
}
