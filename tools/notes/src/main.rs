//! `just notes`：把「当前版本」的更新日志写进 `docs/releases/<版本>.md`。
//!
//! 生成器与构建脚本共用同一份代码（`src/release_notes.rs`），这里只是个
//! 「读参数 → 算 → 写文件」的壳。
//!
//! 用法：`rove-notes [版本] [输出文件]`，默认用主工程版本和 `docs/releases/<版本>.md`。

use std::io::Write;
use std::path::{Path, PathBuf};

#[path = "../../../src/release_notes.rs"]
mod release_notes;

// 这个独立工具的 CARGO_PKG_VERSION 是 0.0.0，取主工程 [package] 下的版本。
fn package_version() -> Option<&'static str> {
    include_str!("../../../Cargo.toml")
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[package]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            if key.trim() != "version" {
                return None;
            }
            let value = value.trim().split('#').next()?.trim();
            let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            value.strip_prefix(quote)?.strip_suffix(quote)
        })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let arg = args.next().unwrap_or_default();
    let version = match arg.trim() {
        "" => package_version().ok_or("读取主工程 Cargo.toml 版本失败")?,
        version => version,
    };
    if !release_notes::is_version(version) {
        return Err(format!("无效版本号：{version}，示例：0.2.0 或 0.2.1-rc.1").into());
    }
    // 显式输出路径相对调用目录；历史记录和默认输出始终相对主工程。
    let custom = args.next().map(std::path::absolute).transpose()?;
    if args.next().is_some() {
        return Err("用法：rove-notes [版本] [输出文件]".into());
    }
    std::env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let pinned = PathBuf::from(format!("docs/releases/{version}.md"));
    if custom.is_none() && pinned.is_file() {
        println!("已保留 {}，如需修改请直接编辑", pinned.display());
        return Ok(());
    }

    let text = release_notes::current_notes(version);
    if text.is_empty() {
        return Err("没有可写入的更新记录，请检查版本号和 Git 历史".into());
    }
    let out = custom.as_ref().unwrap_or(&pinned);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if custom.is_some() {
        std::fs::write(out, &text)?;
    } else {
        std::fs::File::create_new(out)?.write_all(text.as_bytes())?;
    }
    let count = text.lines().filter(|line| line.starts_with("- ")).count();
    println!("写入 {}（{count} 条）", out.display());
    Ok(())
}
