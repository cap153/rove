//! Rove 构建脚本与独立图标工具共用的 SVG → 菜单蒙版 / Slint PNG 生成器。
mod catalog;
#[cfg(test)]
mod tests;

use catalog::{Output, ICONS};
use resvg::{tiny_skia, usvg};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIDE: usize = 48;
const SCALE: usize = 4;

fn render_mask(svg: &[u8]) -> Result<Vec<u8>> {
    // usvg 遇到损坏的路径会保留能画的部分。先完整解析每个 d，否则其他
    // 完好的笔画仍可能通过边界检查，把缺了一部分的图标覆盖到所有主题。
    let doc = usvg::roxmltree::Document::parse(std::str::from_utf8(svg)?)?;
    for path in doc.descendants().filter(|node| node.has_tag_name("path")) {
        let data = path.attribute("d").unwrap_or_default().trim();
        if data.is_empty() {
            return Err("SVG 路径缺少 d 数据".into());
        }
        for segment in svgtypes::PathParser::from(data) {
            segment.map_err(|e| format!("SVG 路径无效：{e}"))?;
        }
    }
    let tree = usvg::Tree::from_xmltree(&doc, &usvg::Options::default())?;
    let size = tree.size();
    if size.width() != size.height() {
        return Err("图标画布必须是正方形".into());
    }
    // 先检查含笔画的矢量边界，完全落在画布外的局部路径在栅格化后已看不出来。
    let bounds = tree.root().abs_stroke_bounding_box();
    if bounds.left() < 0.0
        || bounds.top() < 0.0
        || bounds.right() > size.width()
        || bounds.bottom() > size.height()
    {
        return Err("笔画超出画布，图标会被裁切".into());
    }
    let width = SIDE * SCALE;
    let scale = width as f32 / size.width();
    let mut pixmap = tiny_skia::Pixmap::new(width as u32, width as u32).unwrap();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    // 只平均覆盖率，先将完整画布缩到 48×48，再染色。菜单和界面共用同一份轮廓。
    let mut mask = Vec::with_capacity(SIDE * SIDE);
    let (mut left, mut top, mut right, mut bottom) = (SIDE, SIDE, 0, 0);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let mut sum = 0;
            for row in y * SCALE..(y + 1) * SCALE {
                let start = row * width + x * SCALE;
                for pixel in &pixmap.pixels()[start..start + SCALE] {
                    sum += pixel.alpha() as usize;
                }
            }
            let samples = SCALE * SCALE;
            let alpha = ((sum + samples / 2) / samples) as u8;
            mask.push(alpha);
            if alpha > 51 {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    // 以 20% 透明度阈值检查可见范围。最小化按钮很扁，只限制长边。
    if left == SIDE || (right - left).max(bottom - top) < SIDE / 2 {
        return Err("图标为空或可见范围过小".into());
    }
    if left == 0 || top == 0 || right == SIDE || bottom == SIDE {
        return Err("笔画触及画布边缘，可能被裁切".into());
    }
    Ok(mask)
}

fn tinted_png(mask: &[u8], [r, g, b]: [u8; 3]) -> Result<Vec<u8>> {
    // PNG 存直通色；不先预乘再反算，避免半透明边缘偏色。
    let rgba: Vec<_> = mask.iter().flat_map(|&a| [r, g, b, a]).collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, SIDE as u32, SIDE as u32);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba)?;
    writer.finish()?;
    Ok(bytes)
}

fn generate(assets: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let menu = assets.join("menu-icons");
    let ui = assets.join("ui");
    let mut sources = BTreeSet::new();
    let mut files = BTreeMap::new();
    for &(name, variants) in ICONS {
        let source = menu.join(format!("{name}.svg"));
        if !sources.insert(source.clone()) || variants.is_empty() {
            return Err(format!("{} 重复登记或未指定产物", source.display()).into());
        }
        let svg = fs::read(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        let mask = render_mask(&svg).map_err(|e| format!("{}: {e}", source.display()))?;
        let mut add = |path: PathBuf, bytes| -> Result<()> {
            if files.insert(path.clone(), bytes).is_some() {
                return Err(format!("重复的产物：{}", path.display()).into());
            }
            Ok(())
        };
        for variant in variants {
            let mut png = |base, suffix, color| {
                add(
                    ui.join(format!("{base}-{suffix}.png")),
                    tinted_png(&mask, color)?,
                )
            };
            match *variant {
                Output::Menu => add(menu.join(format!("{name}.alpha")), mask.clone())?,
                Output::On(base) => {
                    png(base, "on-dark", [0x9A, 0x9A, 0xA6])?;
                    png(base, "on-light", [0x6C, 0x70, 0x78])?;
                }
                Output::Accent(base) => {
                    png(base, "accent-dark", [0xA7, 0x8B, 0xFA])?;
                    png(base, "accent-light", [0x0E, 0x8A, 0x4A])?;
                }
                Output::White(base) => png(base, "white", [255; 3])?,
            }
        }
    }
    // 清单决定预期产物，不能从已有文件反推，否则删掉一张图就永远查不出来。
    for (dir, output_ext) in [(&menu, "alpha"), (&ui, "png")] {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if dir == &ui && e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", dir.display()).into()),
        };
        for entry in entries {
            let path = entry?.path();
            let Some(ext) = path.extension() else {
                continue;
            };
            // Windows 能按小写路径打开 .PNG，但同一份仓库在 Linux 上会找不到。
            // 扩展名不分大小写地识别，登记的完整路径仍须逐字匹配。
            if (dir == &menu && ext.eq_ignore_ascii_case("svg") && !sources.contains(&path))
                || (ext.eq_ignore_ascii_case(output_ext) && !files.contains_key(&path))
            {
                return Err(format!("未登记的图标：{}，请核对 catalog.rs", path.display()).into());
            }
        }
    }
    Ok(files)
}

pub enum Mode {
    Check,
    Write,
}

// 只检查确实要替换的文件。已同步的只读工作区也能正常编译。
fn check_replaceable(path: &Path) -> io::Result<()> {
    if fs::metadata(path)?.permissions().readonly() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "图标只读，无法更新",
        ));
    }
    #[cfg(windows)]
    {
        // Windows 允许读取不等于允许替换。按 Win32 DELETE 权限试开后立即关闭，
        // 不删除文件；其他程序未共享删除权限时能在替换第一张图前发现冲突。
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        fs::File::options().access_mode(DELETE).open(path)?;
    }
    Ok(())
}

fn stage(path: &Path, bytes: &[u8]) -> io::Result<tempfile::TempPath> {
    let dir = path.parent().unwrap();
    let mut tmp = match tempfile::NamedTempFile::new_in(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            tempfile::NamedTempFile::new_in(dir)?
        }
        result => result?,
    };
    tmp.write_all(bytes)?;
    Ok(tmp.into_temp_path())
}

/// 验证所有图标，返回实际写入数量。Check 模式发现差异即报错，绝不写文件。
pub fn sync(assets: &Path, mode: Mode) -> Result<usize> {
    // 所有源图与输出路径都验证完再落盘，坏 SVG 不会留下半批新图。
    let files = generate(assets)?;
    let mut changes = Vec::new();
    for (path, bytes) in &files {
        let reason = match fs::read(path) {
            Ok(current) if current == *bytes => continue,
            Ok(_) => {
                if matches!(mode, Mode::Write) {
                    check_replaceable(path).map_err(|e| format!("{}: {e}", path.display()))?;
                }
                "内容不符"
            }
            Err(e) if e.kind() == ErrorKind::NotFound => "缺失",
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        };
        println!("{reason}: {}", path.display());
        changes.push((path, bytes));
    }
    if matches!(mode, Mode::Check) && !changes.is_empty() {
        return Err(format!("{} 个产物需要更新，下次构建将自动同步", changes.len()).into());
    }
    // 所有临时文件都写好再替换，避免后续目录不可写或写到一半空间不足时
    // 只更新了菜单或某个主题。每个文件在自己的目录内原子替换。
    let updated = changes.len();
    let mut staged = Vec::with_capacity(updated);
    for (path, bytes) in changes {
        let tmp = stage(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        staged.push((path, tmp));
    }
    for (path, tmp) in staged {
        tmp.persist(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!(
        "{} 个 SVG，{} 个产物，更新 {} 个",
        ICONS.len(),
        files.len(),
        updated
    );
    Ok(updated)
}
