//! 可选的独立入口。正常的 cargo build 已经在 Slint 编译前同步图标。
use rove_icons::{sync, Mode};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = match args.as_slice() {
        [arg] if arg == "--check" => Mode::Check,
        [arg] if arg == "--write" => Mode::Write,
        _ => {
            eprintln!("用法：在仓库根目录运行 rove-icons --check 或 rove-icons --write");
            return ExitCode::FAILURE;
        }
    };
    match sync(Path::new("assets"), mode) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("图标处理失败：{e}");
            ExitCode::FAILURE
        }
    }
}
