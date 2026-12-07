//! 任务 3.2：通过 NTFS USN/FSCTL 直读全盘 MFT 记录（需管理员权限）。
//!
//! 放弃直接 open `\\.\X:\$MFT`（该路径被 Windows 内核独占锁死，常规权限会
//! Access Denied）。采用工业级方案：通过卷句柄发送 `FSCTL_ENUM_USN_DATA`
//! 枚举 MFT 记录，再由文件引用号（fid/parent_fid）重构完整路径。
//!
//! - 仅 NTFS/ReFS 固定盘可用；需管理员权限以打开卷设备。
//! - 任意盘打开失败（无权限 / 非 NTFS / 外接盘）即跳过该盘；
//!   **全部**盘都失败则返回 `None`，由调用方回退到原有 `std::fs` 递归 walker。
//! - 与 walker 保持一致的跳过策略（系统噪声目录）。

// 仅在 Windows 实现中使用的导入按平台拆分，避免 Linux 宿主构建产生
// unused import 警告（本模块在 Linux 下是 no-op，直接回退 walker）。
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
use std::collections::HashSet;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::Ordering;

#[cfg(windows)]
use super::index::{DirNames, REC_ROOT};
#[cfg(windows)]
use super::index_builder::Builder;
#[cfg(windows)]
use super::pinyin_fields;
#[cfg(windows)]
use crate::logln;

/// 尽可能用目录总表建索引，返回**这条路没覆盖到的盘**。
///
/// 每块盘单独判定：NTFS 且能打开卷 → 用目录总表；**非 NTFS / 没有权限 /
/// 打不开** → 放进返回的列表，由调用方用逐层遍历补上。所以混合盘的机器
/// （NTFS + exFAT / ReFS）不会因为一块盘走不通就整盘漏掉。
///
/// `filter` 为用户自定义的排除路径/通配符。
#[cfg(windows)]
pub fn build_via_mft(
    builder: &mut Builder,
    stop: &AtomicBool,
    filter: &super::filter::IndexFilter,
    names: &DirNames,
) -> Vec<PathBuf> {
    let mut uncovered: Vec<PathBuf> = Vec::new();
    for drive in super::index::list_roots() {
        if stop.load(Ordering::Relaxed) || builder.errored() {
            break;
        }
        if scan_drive_mft(&drive, builder, stop, filter, names).is_none() {
            uncovered.push(drive);
        }
    }
    uncovered
}

/// 非 Windows 平台无 MFT：所有盘都算「没覆盖」，由调用方逐层遍历。
#[cfg(not(windows))]
pub fn build_via_mft(
    _builder: &mut Builder,
    _stop: &AtomicBool,
    _filter: &super::filter::IndexFilter,
    _names: &DirNames,
) -> Vec<PathBuf> {
    super::index::list_roots()
}

/// 解析单个盘的 MFT/USN 并写入索引；该盘不可用时返回 `None`。
#[cfg(windows)]
fn scan_drive_mft(
    drive: &Path,
    builder: &mut Builder,
    stop: &AtomicBool,
    filter: &super::filter::IndexFilter,
    names: &DirNames,
) -> Option<usize> {
    let letter = drive
        .to_string_lossy()
        .trim_end_matches([':', '\\'])
        .to_string();
    if letter.is_empty() {
        return None;
    }

    let drive_char = letter.chars().next()?;
    let t0 = std::time::Instant::now();

    // 1. 打开卷设备（需管理员权限；失败多为无权限或非 NTFS/ReFS）。
    let volume = match usn_journal_rs::volume::Volume::from_drive_letter(drive_char) {
        Ok(v) => v,
        Err(e) => {
            // 非管理员运行时的预期现像（每个卷一次），降为详细级避免刷屏。
            crate::logv!("mft: {letter}: open volume handle failed (need admin / non-NTFS): {e}");
            return None;
        }
    };

    let mft = volume.mft();
    // 必须用带 LRU 缓存的解析器：无缓存版每条记录都会 OpenFileById 打开
    // 父目录句柄（百万级条目 = 百万次句柄打开，慢到不可用）；缓存版把目录
    // 路径入 LRU（4096 条），同目录下的文件直接复用，syscall 降至约每目录一次。
    // resolve_path 需要 &mut self，故必须为 mut。
    let mut resolver = volume.path_resolver_with_cache();
    // 已判定为噪音的目录 fid 集合。`FSCTL_ENUM_USN_DATA` 按 fid 升序枚举，
    // 父目录必先于子孙出现，因此记下一次就能让整棵子树后续零成本剪枝。
    // 这是 C 盘耗时的大头：WinSxS/System32 等近百万文件根本不该走到路径解析。
    let mut noise_fids: HashSet<u64> = HashSet::new();
    // 已入索引的目录 fid → 记录下标。条目几百字节的东西一概不留，这里只有
    // 「目录 8 字节 + 下标 4 字节」，几十万个目录也就几 MB。
    let mut dir_ids: std::collections::HashMap<u64, u32> = std::collections::HashMap::new();
    let vol = drive_char.to_ascii_uppercase() as u8;
    let mut count = 0usize;
    // 统计漏斗：内核吐出多少条、被哪一步丢掉多少。
    // 索引「条目少得不正常」时，只有这三组数字能区分「枚举本身就没吐出来」
    // 和「吐出来了但被我们剪掉了」——两者修法完全不同。
    let mut seen = 0usize;
    let mut drop_noise = 0usize;
    let mut drop_filter = 0usize;
    let mut drop_meta = 0usize;
    let mut drop_orphan = 0usize;
    let mut resolve_fail = 0usize;

    // 2. 流式遍历内核吐出的 MFT 记录（内部按 64KB 缓冲批量读取）。
    for entry_res in mft.iter() {
        if stop.load(Ordering::Relaxed) || builder.errored() {
            break;
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => continue,
        };

        // 剪枝前置（一）：父目录已在噪音集合 → 登记自身 fid（若是目录）并跳过。
        //
        // 登记自身 fid 是**必需**的：不登记就会「断链」——孙辈的 parent_fid
        // 不在集合内，会重新掉回昂贵的 resolve_path。实测 C:\Windows 下
        // System32/drivers/WinSxS 等深层子树正是因此全量解析，剪枝形同虚设
        // （C 盘 8.3s，比不优化还慢）。登记后噪音标记沿目录链一路下传。
        // 严禁对已确定舍弃的系统文件执行昂贵的路径回溯（OpenFileById）。
        seen += 1;
        if noise_fids.contains(&entry.parent_fid) {
            if entry.is_dir() {
                noise_fids.insert(entry.fid);
            }
            drop_noise += 1;
            continue;
        }

        // MftEntry.file_name 是 OsString 字段（无 file_name() 方法）。
        let file_name = entry.file_name.to_string_lossy();
        // 跳过 $MFT / $LogFile / $Bitmap 等系统元文件。
        if file_name.starts_with('$') {
            drop_meta += 1;
            continue;
        }

        // is_dir()（无 is_directory() 方法）。
        let is_dir = entry.is_dir();
        // 剪枝前置（二）：目录名命中噪音表 → 记下 fid 后跳过，
        // 其整棵子树都会被上面（一）拦下，无需再解析任何一个子孙。
        if is_dir && names.matches(&file_name) {
            noise_fids.insert(entry.fid);
            drop_noise += 1;
            continue;
        }

        // 3. 将文件引用号解析为完整绝对路径；解析不出时退化为盘根 + 文件名。
        let path: PathBuf = match resolver.resolve_path(&entry) {
            Some(p) => p,
            None => {
                resolve_fail += 1;
                drive.join(&*file_name)
            }
        };

        // 兜底：目录名看不出、但解析出的路径落在噪音子树内（理论上已被
        // （一）（二）覆盖，此处防枚举顺序异常）。目录同样登记 fid 惠及子孙。
        // 文件额外按默认垃圾后缀 + 用户通配符拦截。
        if is_dir {
            if filter.is_skipped_dir(&path) {
                noise_fids.insert(entry.fid);
                drop_filter += 1;
                continue;
            }
        } else if filter.is_skipped_file(&path) {
            drop_filter += 1;
            continue;
        }

        // 父目录不在已收录集合里 = 父链断了：父目录的记录已被删除 / 记录号被
        // 回收，它的子项还留在 MFT 里。这时按 fid 传播的剪枝**看不见祖先**，
        // 整棵子树会以「孤儿」身份进索引（真机上光 `C:\Windows\...\LCU`
        // 就漏进 38 万条，占整个索引的 86%）。只能拿解析出的路径逐段过名单。
        let parent = dir_ids.get(&entry.parent_fid).copied().unwrap_or(REC_ROOT);
        if parent == REC_ROOT && path_has_skipped_segment(&path, names) {
            if is_dir {
                noise_fids.insert(entry.fid);
            }
            drop_orphan += 1;
            continue;
        }

        let fields = pinyin_fields(&file_name);
        // 父目录已经在索引里就只存名字；否则（被剪掉 / 没解析出父目录）
        // 整条存完整路径 —— 与旧的「先攒后压」做法等价。
        let id = if parent == REC_ROOT {
            builder.push(parent, &path.to_string_lossy(), &fields, is_dir, vol)
        } else {
            builder.push(parent, &file_name, &fields, is_dir, vol)
        };
        if is_dir {
            dir_ids.insert(entry.fid, id);
        }
        count += 1;
    }

    // level 1：建索引是低频、用户可感知的事件，且这几行是「条目为什么这么少」
    // 的唯一现场证据（不依赖 ROVE_LOG）。
    logln!(
        "mft: {letter}: kept={count} seen={seen} in {:.1}s drop(noise={drop_noise} orphan={drop_orphan} filter={drop_filter} meta={drop_meta}) resolve_fail={resolve_fail} stop={}",
        t0.elapsed().as_secs_f64(),
        stop.load(Ordering::Relaxed)
    );
    if count == 0 {
        // 一条都收不到 = 这盘用不了这条路（非 NTFS / 刚格式化 / 权限不足），
        // 交给调用方用逐层遍历补上 —— **不能**因此就把整盘丢下不管。
        logln!("mft: {letter}: 0 usable entries -> falls back to the folder walk");
        None
    } else {
        Some(count)
    }
}

/// 路径里有没有任何一段命中目录名名单（父链断掉时的兜底判定）。
#[cfg(windows)]
fn path_has_skipped_segment(path: &Path, names: &DirNames) -> bool {
    path.components().any(|c| match c {
        std::path::Component::Normal(part) => part
            .to_str()
            .map(|s| names.matches(s))
            .unwrap_or(false),
        _ => false,
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 父链断掉时（父目录记录已被删除/回收），只能按路径段兜底：
    /// 只要任何一层命中名单就整棵剪掉。
    #[test]
    fn skipped_segment_anywhere_in_the_path() {
        let names = DirNames::from_names(super::super::index::DEFAULT_EXCLUDED_DIR_NAMES);
        assert!(path_has_skipped_segment(
            Path::new(r"C:\Windows\servicing\LCU\Package_for_RollupFix~x\abc.dll"),
            &names
        ));
        assert!(path_has_skipped_segment(
            Path::new(r"C:\Users\me\AppData\Local\Temp\a.bin"),
            &names
        ));
        assert!(path_has_skipped_segment(
            Path::new(r"D:\my_program\tool\a.exe"),
            &names
        ));
        assert!(!path_has_skipped_segment(
            Path::new(r"D:\Video\麻豆\a.mp4"),
            &names
        ));
        assert!(!path_has_skipped_segment(Path::new(r"D:\MyWindows\a.iso"), &names));
    }

    #[test]
    fn noise_paths_are_filtered() {
        // 系统/缓存目录按名字跳过（名单用户可改，默认里有这几项）。
        let names = DirNames::from_names(super::super::index::DEFAULT_EXCLUDED_DIR_NAMES);
        for n in [
            "Windows",
            "WINDOWS",
            "winsxs",
            "AppData",
            "Program Files",
            "$Recycle.Bin",
            "System Volume Information",
        ] {
            let want = !matches!(n, "winsxs");
            assert_eq!(names.matches(n), want, "{n} 判定不符预期");
        }
        // 用户数据不应被误伤。
        assert!(!names.matches("Projects"));
        assert!(!names.matches("MyWindows"));
        assert!(!names.matches("文档"));
        // 默认垃圾后缀：.log/.tmp 等文件被 is_skipped_file 拦截。
        let f = super::super::filter::IndexFilter::new(&[]);
        assert!(f.is_skipped_file(Path::new(r"C:\Users\me\AppData\Local\Temp\scratch.tmp")));
        assert!(!f.is_skipped_file(Path::new(r"D:\Projects\rove\src\main.rs")));
        // 用户自定义排除路径：整棵子树剪枝，且按分隔符对齐（
        // C:\cache 不应误伤 C:\cache-old）。
        let f2 = super::super::filter::IndexFilter::new(&[
            r"d:\cache".to_string(),
            r"d:\temp files".to_string(),
        ]);
        assert!(f2.is_skipped_dir(Path::new(r"D:\Cache\sub\a.bin")));
        assert!(f2.is_skipped_dir(Path::new(r"D:\Temp Files\a.bin")));
        assert!(!f2.is_skipped_dir(Path::new(r"D:\cache-old\a.bin")));
        assert!(!f2.is_skipped_dir(Path::new(r"D:\Projects\cache\a.bin")));
    }
}
