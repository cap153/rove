//! 原生菜单项图标：内置的 alpha 蒙版 → 按主题染色的 32 位 DIB。
//!
//! 为什么只存 alpha：图标是单色剪影，颜色在运行时按菜单文字色算，所以
//! `assets/menu-icons/*.alpha` 每个只有 48×48 字节（2.3 KB），比 PNG 还小，
//! 也不需要解码器。渲染时按 DPI 缩到菜单实际的图标边长。
//!
//! Windows 不会替我们缩放 `hbmpItem`，所以必须在创建时就把位图做成
//! 「当前 DPI 下的目标尺寸」，否则菜单里会糊或溢出。

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

/// 蒙版边长（`assets/menu-icons/*.alpha` 都是这个尺寸）。
///
/// 48：菜单图标槽在 96 dpi 是 16px、150% 是 24px、200% 是 32px，48 足够覆盖
/// 到 300%，全程都是**缩小**（盒式平均），边缘不会发软。曾经试过直接存 16px
/// 原始像素，100% 下最锐但 150% 下要放大 1.5 倍，实测糊。
const SRC: usize = 48;
/// 96 dpi 下原生菜单图标槽的边长（`SM_CXMENUCHECK`）。
const BASE_PX: u32 = 16;

macro_rules! mask {
    ($name:literal) => {
        include_bytes!(concat!("../../../assets/menu-icons/", $name, ".alpha")) as &[u8]
    };
}

const EDIT: &[u8] = mask!("edit");
const COPY: &[u8] = mask!("copy");
const CUT: &[u8] = mask!("cut");
const STAGE: &[u8] = mask!("stage");
const TRASH: &[u8] = mask!("trash");
const PROPERTIES: &[u8] = mask!("properties");
const RENAME: &[u8] = mask!("rename");
const COPY_PATH: &[u8] = mask!("copy-path");
const OPEN_WITH: &[u8] = mask!("open-with");
const BATCH_RENAME: &[u8] = mask!("batch-rename");
const PASTE: &[u8] = mask!("paste");
const OPEN_SHORTCUT_TARGET: &[u8] = mask!("open-shortcut-target");
const CREATE_SHORTCUT: &[u8] = mask!("create-shortcut");
const DESKTOP_SHORTCUT: &[u8] = mask!("desktop-shortcut");
const TERMINAL: &[u8] = mask!("terminal");
const PIN: &[u8] = mask!("pin");
const FOLDER: &[u8] = mask!("folder");
const ARCHIVE_ADD: &[u8] = mask!("archive-add");
const ARCHIVE_OPEN: &[u8] = mask!("archive-open");
const UNDO: &[u8] = mask!("undo");
const REDO: &[u8] = mask!("redo");
const SHREDDER: &[u8] = mask!("shredder");
const EMPTY_TRASH: &[u8] = mask!("empty-trash");
const REFRESH: &[u8] = mask!("refresh");
const VIEW: &[u8] = mask!("view");
const SORT: &[u8] = mask!("sort");
const SELECT_ALL: &[u8] = mask!("select-all");
const INVERT: &[u8] = mask!("invert");
const OPEN_LOCATION: &[u8] = mask!("open-location");
const NEW_FOLDER: &[u8] = mask!("new-folder");
const NEW_TXT: &[u8] = mask!("new-txt");
const WRENCH: &[u8] = mask!("manage-actions");
const PIN_OFF: &[u8] = mask!("pin-off");

/// 菜单项 key → 图标蒙版。没列出来的项就不显示图标。
pub(super) fn mask_for(key: &str) -> Option<&'static [u8]> {
    // 侧栏条目的菜单 key 后面还挂着路径 / id（`netloc:unpin:C:\…`），只能按前缀认。
    if key.starts_with("netloc:unpin:") || key.starts_with("quick:unpin:") {
        return Some(PIN_OFF);
    }
    if key.starts_with("netloc:edit:") {
        // 与文本文件的「编辑」同一个图标（改网络地址 = 编辑这条记录）。
        return Some(EDIT);
    }
    match key {
        "act:builtin.edit" => Some(EDIT),
        "act:builtin.copy" => Some(COPY),
        // 「剪切」在动作表里叫 builtin.move。
        "act:builtin.move" => Some(CUT),
        "act:builtin.stage" => Some(STAGE),
        "act:builtin.trash" => Some(TRASH),
        "act:builtin.properties" => Some(PROPERTIES),
        "act:builtin.rename" => Some(RENAME),
        "act:builtin.copy_path" => Some(COPY_PATH),
        "act:builtin.open_with" => Some(OPEN_WITH),
        "act:builtin.batch_rename" => Some(BATCH_RENAME),
        // 空白处右键的「粘贴」是命令项，不走动作表。
        "paste" => Some(PASTE),
        // 回收站视图有自己的一套菜单（还原 / 剪切 / 彻底删除 / 属性 / 清空），
        // key 前缀是 recycle- 而不是 act:。
        "recycle-copy" => Some(COPY),
        "recycle-cut" => Some(CUT),
        "recycle-properties" => Some(PROPERTIES),
        "recycle-restore" => Some(UNDO),
        "recycle-purge" => Some(SHREDDER),
        "recycle-empty" => Some(EMPTY_TRASH),
        // 撤销 / 重做（空白处右键）。
        "undo" => Some(UNDO),
        "redo" => Some(REDO),
        // 莱单里的命令项（不走动作表）。
        "refresh" => Some(REFRESH),
        "select_all" => Some(SELECT_ALL),
        "invert_selection" => Some(INVERT),
        "open_location" => Some(OPEN_LOCATION),
        "reveal_explorer" => Some(FOLDER),
        // 空白处右键的「属性」：当前文件夹自己的属性页。
        "bg_properties" => Some(PROPERTIES),
        // 空白处右键的「在此处打开终端」是命令项（CMD_TERMINAL），不是动作表里的
        // `builtin.terminal`，两个 key 都要认。
        "terminal" => Some(TERMINAL),
        // 空白处右键的新建两项 + 管理右键动作。
        "new_folder" => Some(NEW_FOLDER),
        "new_txt" => Some(NEW_TXT),
        "manage_actions" => Some(WRENCH),
        // 快捷方式三项。
        "act:builtin.open_shortcut_target" => Some(OPEN_SHORTCUT_TARGET),
        "act:builtin.create_shortcut" => Some(CREATE_SHORTCUT),
        "act:builtin.send_to_desktop" => Some(DESKTOP_SHORTCUT),
        "act:builtin.terminal" => Some(TERMINAL),
        "act:builtin.pin_quick" => Some(PIN),
        // 压缩：压缩包一项，三种解压用同一个「打开包裹」。
        "act:builtin.archive_add" => Some(ARCHIVE_ADD),
        // 「添加到压缩文件」（弹软件自己的打包界面）与上面那条同一个图标。
        "act:builtin.archive_add_dialog" => Some(ARCHIVE_ADD),
        "act:builtin.archive_extract_files" => Some(ARCHIVE_OPEN),
        "act:builtin.archive_extract_here" => Some(ARCHIVE_OPEN),
        "act:builtin.archive_extract" => Some(ARCHIVE_OPEN),
        _ => None,
    }
}

/// 「视图 / 排序方式」这两个子菜单的图标。
///
/// 子菜单节点在 IPC 里只带最终文案（没有 key），所以按两边语言的文案匹配 ——
/// 这两条文案是我们自己定义的，不会和别的子菜单撞名。
pub(super) fn submenu_mask(label: &str) -> Option<&'static [u8]> {
    match label {
        "视图" | "View" => Some(VIEW),
        "排序方式" | "Sort by" => Some(SORT),
        _ => None,
    }
}

/// 当前窗口 DPI 下的图标边长。
pub(super) fn target_px(host: HWND) -> usize {
    let dpi = unsafe { GetDpiForWindow(host.0 as _) };
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((BASE_PX * dpi + 48) / 96).max(8) as usize
}

/// 把 `SRC×SRC` 的 alpha 蒙版做成 `px×px` 的 32 位 DIB（预乘 alpha）。
///
/// 缩小时用盒式平均（每个目标像素覆盖的源块取均值），比最近邻干净得多 ——
/// 菜单里图标边缘一旦有锯齿非常刺眼。
pub(super) fn build(mask: &[u8], px: usize, dark: bool) -> Option<HBITMAP> {
    if mask.len() < SRC * SRC || px == 0 || px > SRC * 4 {
        return None;
    }
    // 深色菜单接近白字，浅色菜单接近黑字：用菜单文字色染蒙版。
    let (r, g, b): (u32, u32, u32) = if dark { (0xE6, 0xE6, 0xE6) } else { (0x1A, 0x1A, 0x1A) };

    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: px as i32,
        // 负高度 = 自上而下，和蒙版的行序一致。
        biHeight: -(px as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = unsafe {
        CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)
    }
    .ok()?;
    if bits.is_null() {
        return None;
    }

    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, px * px * 4) };
    // 缩放：缩小用盒式平均（比最近邻干净），放大用双线性（1:1 时两条路径等价）。
    let sample = |dx: usize, dy: usize| -> u8 {
        if px <= SRC {
            let y0 = dy * SRC / px;
            let y1 = (((dy + 1) * SRC).div_ceil(px)).min(SRC).max(y0 + 1);
            let x0 = dx * SRC / px;
            let x1 = (((dx + 1) * SRC).div_ceil(px)).min(SRC).max(x0 + 1);
            let mut sum = 0u32;
            let mut count = 0u32;
            for sy in y0..y1 {
                let row = sy * SRC;
                for sx in x0..x1 {
                    sum += mask[row + sx] as u32;
                    count += 1;
                }
            }
            if count == 0 {
                0
            } else {
                (sum / count) as u8
            }
        } else {
            // 目标像素中心映射回源坐标（减 0.5 是因为像素中心在 +0.5 处）。
            let fx = ((dx as f32 + 0.5) * SRC as f32 / px as f32 - 0.5).max(0.0);
            let fy = ((dy as f32 + 0.5) * SRC as f32 / px as f32 - 0.5).max(0.0);
            let x0 = fx.floor() as usize;
            let y0 = fy.floor() as usize;
            let x1 = (x0 + 1).min(SRC - 1);
            let y1 = (y0 + 1).min(SRC - 1);
            let tx = fx - x0 as f32;
            let ty = fy - y0 as f32;
            let at = |x: usize, y: usize| mask[y * SRC + x] as f32;
            let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
            let bottom = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
            (top * (1.0 - ty) + bottom * ty).round().clamp(0.0, 255.0) as u8
        }
    };

    for dy in 0..px {
        for dx in 0..px {
            let alpha = sample(dx, dy);
            // 预乘：菜单用 AlphaBlend 合成，未预乘会在边缘留一圈亮边。
            let a = alpha as u32;
            let o = (dy * px + dx) * 4;
            dst[o] = ((b * a) / 255) as u8;
            dst[o + 1] = ((g * a) / 255) as u8;
            dst[o + 2] = ((r * a) / 255) as u8;
            dst[o + 3] = alpha;
        }
    }
    Some(bitmap)
}
