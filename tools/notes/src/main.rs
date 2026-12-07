//! `just notes`：把「当前版本」的更新日志写进 `docs/releases/<版本>.md`。
//!
//! 生成器与构建脚本共用同一份代码（`src/release_notes.rs`），这里只是个
//! 「读参数 → 算 → 写文件」的壳。
//!
//! 用法：`rove-notes <版本> <输出文件>`

#[path = "../../../src/release_notes.rs"]
mod release_notes;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(version), Some(out)) = (args.next(), args.next()) else {
        eprintln!("用法: rove-notes <版本> <输出文件>");
        std::process::exit(2);
    };
    let notes = release_notes::generate(&version);
    if let Some(parent) = std::path::Path::new(&out).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(err) = std::fs::write(&out, notes.current_text()) {
        eprintln!("写入 {out} 失败: {err}");
        std::process::exit(1);
    }
}
