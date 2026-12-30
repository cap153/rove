//! `just notes`：把「当前版本」的更新日志写进 `docs/releases/<版本>.md`。
//!
//! 生成器与构建脚本共用同一份代码（`src/release_notes.rs`），这里只是个
//! 「读参数 → 算 → 写文件」的壳。
//!
//! 用法：`rove-notes [版本] [输出文件]`，默认用主工程版本和 `docs/releases/<版本>.md`。

#[path = "../../../src/release_notes.rs"]
mod release_notes;

// 这个独立工具的 CARGO_PKG_VERSION 是 0.0.0，取主工程 [package] 下的版本。
fn package_version() -> Option<&'static str> {
    let (_, package) = include_str!("../../../Cargo.toml").split_once("[package]")?;
    package
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            if key.trim() != "version" {
                return None;
            }
            let (version, _) = value.trim().strip_prefix('"')?.split_once('"')?;
            Some(version)
        })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let arg = args.next().unwrap_or_default();
    let version = match arg.trim() {
        "" => package_version().unwrap_or_default(),
        version => version,
    };
    if version.is_empty() {
        eprintln!("读取主工程 Cargo.toml 版本失败");
        std::process::exit(1);
    }
    let out = args
        .next()
        .unwrap_or_else(|| format!("docs/releases/{version}.md"));
    let notes = release_notes::generate(version);
    let text = notes.current_text();
    if let Some(parent) = std::path::Path::new(&out).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(err) = std::fs::write(&out, text) {
        eprintln!("写入 {out} 失败: {err}");
        std::process::exit(1);
    }
    let count = text.lines().filter(|line| line.starts_with("- ")).count();
    println!("写入 {out}（{count} 条）");
}
