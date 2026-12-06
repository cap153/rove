//! 显示用的「emoji 呈现」转换。
//!
//! 界面字体（Microsoft YaHei UI）里没有 `❤`、`✔` 这类字符，而排版库按 Unicode
//! 的规则把它们当作「文本呈现」，只在文本字体里找 —— 找不到就画方框。补一个
//! 变体选择符（U+FE0F）让它改按「emoji 呈现」去找，才会落到系统的彩色 emoji
//! 字体上，和资源管理器一样画出图形（实测：`❤` 从 8.9px 的方框变成 16.7px 的
//! 红心）。
//!
//! 只对**界面确实画不出字形**的字符补：逐个问系统「这个字符在当前字体里有没有
//! 字形」，所以本来就有的字符（`★`、`▶`、`♪`）保持原样，不会莫名其妙变成彩色
//! emoji。
//!
//! 转换只作用于显示用的字符串；真实文件名、重命名框、排序、搜索、剪贴板都不经过
//! 这里。

use std::borrow::Cow;

/// 变体选择符 16（emoji 呈现）。
const VS16: char = '\u{FE0F}';
/// 变体选择符 15（文本呈现）。
const VS15: char = '\u{FE0E}';

/// 零宽字符：变体选择符、零宽连接符、方向标记。它们本身不占位，也不该在后面补。
pub(crate) fn is_zero_width(c: char) -> bool {
    matches!(c as u32, 0x200B..=0x200F | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

/// 组合附加符（重音符号、天城文/泰文的附加符、假名浊点等）：补选择符会改变它
/// 依附的基字符，直接跳过。
pub(crate) fn is_combining(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20F0
            | 0x3099..=0x309A
            | 0xFE20..=0xFE2F
    )
}

/// 这个字符是否落在 Unicode 的 emoji 区段里。
///
/// 光看「字体里没有字形」还不够：`▶`(U+25B6) 之类当前字体也没有，但排版库的
/// 回退链能画出正常的单色三角形，补选择符反而会把它变成彩色 emoji。只对 emoji
/// 区段里的字符动手，其余字符维持原样。
fn is_emoji_block(c: char) -> bool {
    matches!(
        c as u32,
        0x00A9
            | 0x00AE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x23FF
            | 0x24C2
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B00..=0x2BFF
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1FAFF
    )
}

/// 该不该给这个字符补一个 emoji 呈现选择符。
fn needs_vs16(c: char, next: Option<char>, covered: impl Fn(char) -> bool) -> bool {
    !c.is_ascii()
        && is_emoji_block(c)
        && !is_zero_width(c)
        && !is_combining(c)
        && next != Some(VS16)
        && next != Some(VS15)
        && !covered(c)
}

/// 名称的显示形式：界面画不出字形的 emoji 补上选择符；不需要时原样借用。
pub fn display_name(name: &str) -> Cow<'_, str> {
    display_name_with(name, crate::app::name_glyph_covered)
}

/// `display_name` 的实现，字形覆盖与否由调用方给出（便于单测）。
fn display_name_with(name: &str, covered: impl Fn(char) -> bool) -> Cow<'_, str> {
    if name.is_ascii() {
        return Cow::Borrowed(name);
    }
    let mut out: Option<String> = None;
    let mut it = name.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let next = it.peek().map(|(_, n)| *n);
        let add = needs_vs16(c, next, &covered);
        match out.as_mut() {
            Some(s) => s.push(c),
            None if add => {
                let mut s = String::with_capacity(name.len() + 8);
                s.push_str(&name[..i]);
                s.push(c);
                out = Some(s);
            }
            None => {}
        }
        if add {
            if let Some(s) = out.as_mut() {
                s.push(VS16);
            }
        }
    }
    match out {
        Some(s) => Cow::Owned(s),
        None => Cow::Borrowed(name),
    }
}

/// `display_name` 的逆操作：把显示时补上的选择符去掉，还原成真实文件名。
///
/// 重命名输入框里放的是显示形式（这样 `❤` 不会变成方框），提交时必须还原 ——
/// 只删「跟着缺字形基字符、且后面没有别的东西」的那一个，用户自己带的选择符
/// 保持不变。
pub fn plain_name(name: &str) -> Cow<'_, str> {
    plain_name_with(name, crate::app::name_glyph_covered)
}

/// `plain_name` 的实现，字形覆盖与否由调用方给出（便于单测）。
fn plain_name_with(name: &str, covered: impl Fn(char) -> bool) -> Cow<'_, str> {
    if !name.contains(VS16) {
        return Cow::Borrowed(name);
    }
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == VS16 {
            // 开头就剩一个选择符（用户把前面的基字符删掉了）：它依附不到任何字符，
            // 留着只会让文件名以一个看不见的字符开头。
            if i == 0 || out.is_empty() {
                i += 1;
                continue;
            }
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            // 与插入时的判断完全同源：跟在这个基字符后面、且它缺字形 → 是我们补的。
            if needs_vs16(prev, next, &covered) {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 字体里没有的字符补一个选择符，有的保持原样。
    #[test]
    fn adds_selector_only_for_missing_glyphs() {
        let covered = |c: char| c == '★' || c == '計';
        assert_eq!(display_name_with("❤", covered), "❤\u{FE0F}");
        assert_eq!(display_name_with("★", covered), "★");
        assert_eq!(display_name_with("計", covered), "計");
        assert_eq!(display_name_with("plain.txt", covered), "plain.txt");
        // 已经带选择符的不再补第二个。
        assert_eq!(display_name_with("❤\u{FE0F}", covered), "❤\u{FE0F}");
        assert_eq!(display_name_with("❤\u{FE0E}", |_| false), "❤\u{FE0E}");
        // 组合附加符不补（会改变它依附的基字符）。
        assert_eq!(display_name_with("\u{0300}", |_| false), "\u{0300}");
        // 混在中间：只在缺字形的那个后面补。
        assert_eq!(display_name_with("a❤b★", covered), "a❤\u{FE0F}b★");
        // emoji 区段之外即使字体没有字形也不补（`▶` 这类靠回退字体画单色字形，
        // 补了会变成彩色 emoji）。
        assert_eq!(display_name_with("▶", |_| false), "▶");
        assert_eq!(display_name_with("á", |_| false), "á");
    }

    /// 补上的选择符能原样还原；用户自己带的不动。
    #[test]
    fn plain_name_round_trips() {
        let covered = |c: char| c == '★' || c == '計';
        for name in ["❤❤❤ secret.txt", "a❤b★c.txt", "計算.txt", "plain.txt"] {
            let shown = display_name_with(name, covered);
            assert_eq!(plain_name_with(&shown, covered), name, "shown={shown:?}");
        }
        // 用户自己写的 `❤️`（带选择符）在名字里本来就存在 → 不会被删。
        assert_eq!(plain_name_with("❤\u{FE0F}", |_| true), "❤\u{FE0F}");
        // 基字符被删掉、只剩选择符：不留在文件名开头。
        assert_eq!(plain_name_with("\u{FE0F}a.txt", |_| false), "a.txt");
    }

    /// 纯 ASCII 名字必须原样借用（不分配、不改变内容）。
    #[test]
    fn ascii_is_borrowed() {
        assert!(matches!(display_name_with("a.txt", |_| false), Cow::Borrowed(_)));
        assert!(matches!(display_name_with("❤", |_| false), Cow::Owned(_)));
    }
}
