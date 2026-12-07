//! 更新日志的生成器：从 git 历史与 `docs/releases/*.md` 里算出「当前版本」
//! 与「已发布版本」两段 markdown。
//!
//! 同一份代码有两个使用者：
//!
//! * `build.rs`（正常编译时）：算完写进 `$OUT_DIR/release_notes.rs` 供 exe 内嵌；
//! * `tools/notes.rs`（`just notes`）：只把当前版本那段写进 `docs/releases/<版本>.md`。
//!
//! 抽出来是为了 `just notes` 不必为此编一遍整个程序 —— 它只要跑这个生成器。
//!
//! 只在构建脚本里生效的 `cargo:rerun-if-changed` 由 `watch` 统一发：只有构建
//! 脚本会先调 `run_as_build_script`，小工具调用时一行都不打印。

// 两个使用者各用一部分（构建脚本要 `write_to_out_dir`，小工具只要当前版本的
// 文本），所以「对方没用到」在这里是正常的。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// 一个提交在更新日志里的归类。
#[derive(Clone, Copy, PartialEq)]
enum Tag {
    New,
    Setting,
    Improved,
    Fixed,
}

impl Tag {
    fn label(self) -> &'static str {
        match self {
            Tag::New => "新功能",
            Tag::Setting => "新设置",
            Tag::Improved => "改进",
            Tag::Fixed => "修复",
        }
    }
    fn order(self) -> u8 {
        match self {
            Tag::New => 0,
            Tag::Setting => 1,
            Tag::Improved => 2,
            Tag::Fixed => 3,
        }
    }
}

pub struct Generated {
    current: String,
    released: Vec<(String, String)>,
    build_id: String,
}

pub fn generate(version: &str) -> Generated {
    let released = read_released(version);
    Generated {
        current: current_notes(version),
        released,
        build_id: build_id(),
    }
}

impl Generated {
    pub fn current_text(&self) -> &str {
        &self.current
    }

    pub fn write_to_out_dir(&self) -> std::io::Result<()> {
        let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let mut code = String::new();
        code.push_str("// 由 build.rs 生成，勿手改。\n");
        code.push_str(&format!(
            "pub const BUILD_ID: &str = {};\n",
            quote(&self.build_id)
        ));
        code.push_str(&format!(
            "pub const CURRENT_NOTES: &str = {};\n",
            quote(&self.current)
        ));
        code.push_str("pub const RELEASED_NOTES: &[(&str, &str)] = &[\n");
        for (version, text) in &self.released {
            code.push_str(&format!("    ({}, {}),\n", quote(version), quote(text)));
        }
        code.push_str("];\n");
        std::fs::write(out.join("release_notes.rs"), code)?;
        // 顺手留一份人可读的副本，`just notes` 直接拷它入库。
        std::fs::write(out.join("current_notes.md"), &self.current)?;
        Ok(())
    }
}

/// Rust 字符串字面量（`{:?}` 会顺带转义引号和控制字符）。
fn quote(text: &str) -> String {
    format!("{text:?}")
}

fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// 构建号：`2026-02-14 10:22 · 3f9c1aa`（UTC 时间 + 短哈希）。取不到就留空。
fn build_id() -> String {
    watch(".git/HEAD");
    let hash = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let stamp = utc_stamp();
    match (stamp.is_empty(), hash.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("{stamp} UTC"),
        (true, false) => hash,
        (false, false) => format!("{stamp} UTC · {hash}"),
    }
}

/// 当前时刻的 `YYYY-MM-DD HH:MM`（UTC）。
///
/// 自己算而不是调 `date`：Windows 上没有 `-u +%F %R` 这套参数，构建脚本
/// 不该因为换了宿主系统就编出一串空字符串。
fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // 公历从 1970-01-01 开始推算（Howard Hinnant 的 civil_from_days）。
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rest / 3600,
        (rest % 3600) / 60
    )
}

/// 当前版本的更新日志：上一个 tag 到 `HEAD`（或本版本的 tag）之间的提交。
fn current_notes(version: &str) -> String {
    // 提交变了要重跑。`.git/refs` 是目录，mtime 会跟着新 ref 变。
    watch(".git/refs");
    watch("src");

    // 当前版本已经有固化的 `docs/releases/<版本>.md`（发布前 `just notes`
    // 生成、跟 tag 一起提交）就直接用它。CI 是浅克隆检出 tag（`actions/
    // checkout` 默认 fetch-depth: 1，且不带 tag），`git log` 只能看到一条
    // 提交，现算的结果就是「一行发布说明」—— 本机有完整历史所以看不出问题。
    let pinned = Path::new("docs/releases").join(format!("{version}.md"));
    if let Ok(text) = std::fs::read_to_string(&pinned) {
        watch(&pinned.display().to_string());
        return collapse(&text);
    }

    // 起点：比目标版本小的那些 tag 里最大的一个（版本号数值比较，不是字典序）。
    let tags = git(&["tag", "--sort=-v:refname"]).unwrap_or_default();
    let base = tags
        .lines()
        .map(str::trim)
        .filter_map(|t| t.strip_prefix('v'))
        .filter(|v| is_version(v))
        .find(|v| compare_versions(v, version) == std::cmp::Ordering::Less);
    let own_tag = format!("v{version}");
    let has_own_tag = tags.lines().any(|t| t.trim() == own_tag);
    let range = match (base, has_own_tag) {
        (Some(tag), true) => format!("v{tag}..{own_tag}"),
        (Some(tag), false) => format!("v{tag}..HEAD"),
        // 还没有任何更早的 tag：从第一条提交算起。
        (None, true) => own_tag.clone(),
        (None, false) => "HEAD".to_string(),
    };
    // 监听的是 ref 文件（tag 名字本身不是路径，Cargo 会静默忽略）。
    watch(&format!(".git/refs/tags/{own_tag}"));
    let log = git(&["log", &range, "--no-merges", "--pretty=%s", "--reverse"]).unwrap_or_default();
    bullets(&log)
}

/// 已发布版本：`docs/releases/<版本>.md`，按版本倒序。当前版本已有的
/// 固化文件要跳过（否则关于页里同一版会出现两次）。
fn read_released(current: &str) -> Vec<(String, String)> {
    watch("docs/releases");
    let dir = Path::new("docs/releases");
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        // 只认版本号文件名（`0.1.5.en` 这种旁挂文件不进列表）；当前版本由
        // git 现算、更高版本还没发布，都不该出现在「历史」里。
        if !is_version(stem) || stem == current {
            continue;
        }
        if compare_versions(stem, current) == std::cmp::Ordering::Greater {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.push((stem.to_string(), collapse(&text)));
        }
    }
    out.sort_by(|a, b| compare_versions(&b.0, &a.0));
    out
}

/// 版本号：`X.Y.Z` 或 `X.Y.Z-<预发布>`（`0.1.6-rc.1` 这种 GitHub 预览版也要认）。
fn is_version(text: &str) -> bool {
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let core_ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let pre_ok = pre.is_none_or(|p| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    });
    core_ok && pre_ok
}

/// 版本比较：先比 `X.Y.Z`，再比预发布后缀（正式版 > 同号预览版，`rc.2` > `rc.1`）。
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |v: &str| -> (Vec<u32>, Option<String>) {
        match v.split_once('-') {
            Some((core, pre)) => (
                core.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
                Some(pre.to_string()),
            ),
            None => (core_parts(v), None),
        }
    };
    fn core_parts(v: &str) -> Vec<u32> {
        v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (a_core, a_pre) = split(a);
    let (b_core, b_pre) = split(b);
    match a_core.cmp(&b_core) {
        std::cmp::Ordering::Equal => {}
        other => return other,
    }
    match (a_pre, b_pre) {
        (None, None) => std::cmp::Ordering::Equal,
        // 没有预览后缀 = 正式版，比任何预览版都新。
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => {
            let segments = |v: &str| -> Vec<String> { v.split('.').map(str::to_string).collect() };
            let (a, b) = (segments(&a), segments(&b));
            for (x, y) in a.iter().zip(b.iter()) {
                let ord = match (x.parse::<u32>(), y.parse::<u32>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    _ => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

/// 提交行 → markdown 条目（按类型排序，内部提交丢弃）。
fn bullets(log: &str) -> String {
    let mut items: Vec<(Tag, String)> = Vec::new();
    for line in log.lines() {
        if let Some((tag, text)) = classify(line) {
            items.push((tag, text));
        }
    }
    if items.is_empty() {
        return String::new();
    }
    // 稳定排序：同类内部保持提交顺序（时间顺序）。
    items.sort_by_key(|(tag, _)| tag.order());
    let mut out = String::new();
    for (tag, text) in items {
        out.push_str(&format!("- [{}] {}\n", tag.label(), text));
    }
    out
}

/// 一条提交 →（归类，文案）。`docs:` / `chore:` 这类内部提交返回 None。
fn classify(subject: &str) -> Option<(Tag, String)> {
    let subject = subject.trim();
    if subject.is_empty() {
        return None;
    }
    // 一条提交里可能挂着杂项小尾巴（`fix: xxx;logs: yyy`），逐段看，
    // 只保留面向用户的那些；段内去掉自己的前缀。
    let mut out: Option<(Tag, String)> = None;
    for segment in subject.split([';', '；']) {
        let segment = segment.trim();
        let (kind, rest) = split_prefix(segment);
        let Some(tag) = tag_of(&kind) else { continue };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        match &mut out {
            Some((_, text)) => {
                text.push('；');
                text.push_str(rest);
            }
            None => out = Some((tag, rest.to_string())),
        }
    }
    out
}

/// 把 `fix: 文案` / `fix：文案` / `feat(split): 文案` 拆成（前缀，文案）。
///
/// 容错按实际提交历史来：中英文冒号都认（`fix：`）、冒号两侧多打的空格忽略、
/// 带 scope 的 `feat(split):` 也算同一个类型。
fn split_prefix(segment: &str) -> (String, &str) {
    // 中文前缀（`修复：…`）先认掉：中文不是 ascii 字母，下面的扫描会直接放弃。
    for (word, kind) in [
        ("新功能", "feat"),
        ("新设置", "setting"),
        ("改进", "improve"),
        ("修复", "fix"),
        ("文档", "docs"),
        ("杂项", "chore"),
    ] {
        if let Some(rest) = segment.strip_prefix(word) {
            let rest = rest.trim_start_matches([' ', '\t']);
            for colon in [':', '：'] {
                if let Some(text) = rest.strip_prefix(colon) {
                    return (kind.to_string(), text);
                }
            }
        }
    }

    let mut depth = 0usize;
    let mut end = None;
    for (i, ch) in segment.char_indices() {
        match ch {
            '(' => {
                if depth > 0 {
                    return (String::new(), segment);
                }
                depth = 1;
            }
            ')' => {
                if depth == 0 {
                    return (String::new(), segment);
                }
                depth = 0;
            }
            ':' | '：' if depth == 0 => {
                // `：` 是 3 字节，必须按字符长度截，否则切在多字节字符中间。
                end = Some((i, ch.len_utf8()));
                break;
            }
            // 冒号前的空格（`feat :`）不算破坏前缀。
            ' ' | '\t' if depth == 0 => {}
            c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => {}
            // 第一个词里出现别的字符就不再当前缀看（「拖拽不跟手：…」不算前缀）。
            _ => return (String::new(), segment),
        }
    }
    let Some((at, width)) = end else { return (String::new(), segment) };
    let raw = segment[..at].trim().to_ascii_lowercase();
    // `feat(split)` → `feat`
    let kind = raw.split('(').next().unwrap_or("").trim().to_string();
    if kind.is_empty() || kind.len() > 12 {
        return (String::new(), segment);
    }
    (kind, &segment[at + width..])
}

fn tag_of(kind: &str) -> Option<Tag> {
    match kind {
        "feat" | "feature" | "new" | "add" => Some(Tag::New),
        "setting" | "settings" | "config" => Some(Tag::Setting),
        "perf" | "refactor" | "improve" | "improvement" | "style" | "ux" => Some(Tag::Improved),
        "fix" | "bugfix" | "hotfix" => Some(Tag::Fixed),
        // 内部提交：文档、构建、测试、日志噪音清理。
        "docs" | "doc" | "chore" | "test" | "tests" | "ci" | "build" | "logs" | "log"
        | "release" | "wip" | "merge" => None,
        // 没有前缀（或前缀不认识）也算用户可见的改动。
        "" => Some(Tag::Improved),
        _ => Some(Tag::Improved),
    }
}

/// 把手工维护的文件归一：去掉多余空行 / 首尾空白，行尾统一成 \n。
fn collapse(text: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in text.trim().lines() {
        let line = line.trim_end();
        if line.is_empty() {
            if blank {
                continue;
            }
            blank = true;
        } else {
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}
/// 这次运行是不是构建脚本（`just notes` 那个小工具也会 include 本文件）。
///
/// 不能靠 `OUT_DIR` 判断：`cargo run` 也会把它传给子进程。
static AS_BUILD_SCRIPT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 构建脚本在 `main` 开头调一次，之后 `watch` 才会真的打印 cargo 指令。
pub fn run_as_build_script() {
    AS_BUILD_SCRIPT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 告诉 cargo 这个路径变了就重跑构建脚本。
///
/// 只有构建脚本读得懂这些行；被 `just notes` 调用时打印出来只是噪音。
fn watch(path: &str) {
    if AS_BUILD_SCRIPT.load(std::sync::atomic::Ordering::Relaxed) {
        println!("cargo:rerun-if-changed={path}");
    }
}
