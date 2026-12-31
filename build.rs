//! 构建脚本：同步图标、编译 Slint、嵌 exe 资源，并把「更新日志」在编译期算好写进
//! `$OUT_DIR/release_notes.rs`。
//!
//! 为什么要在这儿做更新日志：manifest 手写每版日志非常耗力，而这个仓库的提交
//! 本来就有 `feat:` / `fix:` 前缀，直接从 git 历史生成就够用。分两层：
//!
//! * **当前版本**：`<上一个 tag>..HEAD` 的提交，每次编译现算，不落仓库，
//!   开发期零噪音。
//! * **已发布版本**：`docs/releases/<版本>.md`，由 `just notes` 从当前版本
//!   固化下来后入库（发版后想润色就手改，不再被 git 历史覆盖）。
//!
//! 生成的 `release_notes.rs` 里是三个常量：`CURRENT_NOTES`（markdown 文本）、
//! `RELEASED_NOTES`（`&[(版本, markdown)]`，按版本倒序）、`BUILD_ID`。

fn main() {
    // 告知共用的生成器「这次是构建脚本」：只有它才该打印 cargo 指令。
    release_notes::run_as_build_script();

    // 同时跟踪源图和产物（包括新增、删除）。Slint 读取 PNG 之前必须完成同步；
    // 作为 build-dependency 直接在宿主运行，无需再启动 Cargo 或争用 target 锁。
    println!("cargo:rerun-if-changed=assets/menu-icons");
    println!("cargo:rerun-if-changed=assets/ui");
    rove_icons::sync(std::path::Path::new("assets"), rove_icons::Mode::Write)
        .unwrap_or_else(|err| panic!("图标生成失败：{err}"));

    // 编译 ui/ 下的 Slint 代码（入口为 main_window.slint，其余经 import 引入）。
    slint_build::compile("ui/main_window.slint").unwrap();

    // exe 图标与版本信息。build.rs 面向 host 编译，无法用 cfg(windows) 判定
    // target，因此在运行时检查 CARGO_CFG_TARGET_OS（与 stools 相同处理）。
    // 图标换了要重新嵌入资源：winresource 自己不会登记依赖，
    // 不写这行的话改了 assets/icon.ico 也得先手动 touch 本文件才会生效。
    println!("cargo:rerun-if-changed=assets/icon.ico");

    // 版本可以用 `ROVE_NOTES_VERSION` 覆盖（`just notes 0.1.4` 拿它生成历史版本）；
    // `ROVE_NOTES_OUT` 指定时，把生成结果顺手写到那个路径（固化成 docs/releases/x.y.z.md）。
    println!("cargo:rerun-if-env-changed=ROVE_NOTES_VERSION");
    println!("cargo:rerun-if-env-changed=ROVE_NOTES_OUT");
    let version = std::env::var("ROVE_NOTES_VERSION")
        .unwrap_or_else(|_| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    let notes = release_notes::generate(&version);
    if let Err(err) = notes.write_to_out_dir() {
        println!("cargo:warning=release notes: {err}");
    }
    if let Ok(path) = std::env::var("ROVE_NOTES_OUT") {
        let text = notes.current_text();
        if let Some(parent) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&path, text) {
            Ok(()) => println!("cargo:warning=release notes written to {path}"),
            Err(err) => println!("cargo:warning=release notes: {path}: {err}"),
        }
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Rove");
        res.set("FileDescription", "Rove File Manager");
        // 文件版本 = Cargo 版本号拆成 4 段（以前这里硬编码 0.1.0.1，升版本后
        // exe 属性里一直是旧号）。缺的段补 0，第四段留给构建号。
        // `0.1.6-rc.1` 这种预览版：只取点号前的数字段，`6-rc` 不算数。
        let core = version.split('-').next().unwrap_or(&version);
        let mut parts = [0u16; 4];
        for (slot, text) in parts.iter_mut().zip(core.split('.').take(4)) {
            *slot = text.parse().unwrap_or(0);
        }
        let packed = ((parts[0] as u64) << 48)
            | ((parts[1] as u64) << 32)
            | ((parts[2] as u64) << 16)
            | parts[3] as u64;
        res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed windows resource: {err}");
        }
    }
}

// 更新日志的生成器与 `just notes` 共用同一份代码（`src/release_notes.rs`），
// 这里只是把它当模块引进来：构建脚本负责算好写进 `$OUT_DIR`。
#[path = "src/release_notes.rs"]
mod release_notes;
