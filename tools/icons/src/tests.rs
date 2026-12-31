use super::*;
use std::io::Cursor;

// 从源图开始，不依赖工作区里是否已有产物；测试只写自己创建的临时目录。
fn fixture() -> Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let menu = tmp.path().join("menu-icons");
    fs::create_dir(&menu)?;
    let originals = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/menu-icons");
    for &(name, _) in ICONS {
        let svg = format!("{name}.svg");
        fs::copy(originals.join(&svg), menu.join(&svg))?;
    }
    Ok(tmp)
}

#[test]
fn full_canvas_is_scaled_before_tinting() -> Result<()> {
    let mask = render_mask(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <rect x="4" y="11" width="16" height="2"/></svg>"#,
    )?;
    assert_eq!(mask.len(), 48 * 48);
    for (i, &alpha) in mask.iter().enumerate() {
        let inside = (8..40).contains(&(i % 48)) && (22..26).contains(&(i / 48));
        assert_eq!(alpha, if inside { 255 } else { 0 });
    }
    Ok(())
}

#[test]
fn reject_invalid_empty_and_clipped_glyphs() {
    assert!(render_mask(b"<svg").is_err());
    for body in [
        "",
        r#"<circle cx="12" cy="12" r="2"/>"#,
        r#"<circle cx="12" cy="12" r="12"/>"#,
        r#"<circle cx="12" cy="12" r="9"/><circle cx="28" cy="12" r="2"/>"#,
    ] {
        let svg =
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{body}</svg>"#);
        assert!(render_mask(svg.as_bytes()).is_err(), "{body}");
    }
}

#[test]
fn invalid_path_must_not_leave_a_plausible_partial_icon() {
    for fragment in [
        r#"<path d="M4 4H20V20H4Z"/><path d="M7 8 L BAD"/>"#,
        r#"<path d="M4 4H20V20H4Z M7 7 L"/>"#,
        r#"<path d="M4 4H20V20H4Z"/><path/>"#,
    ] {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{fragment}</svg>"#
        );
        assert!(render_mask(svg.as_bytes()).is_err(), "{fragment}");
    }
}

#[test]
fn mixed_case_extensions_do_not_bypass_catalog_checks() -> Result<()> {
    let tmp = fixture()?;
    let root = tmp.path();
    sync(root, Mode::Write)?;
    for (dir, name) in [
        ("menu-icons", "extra.SvG"),
        ("menu-icons", "extra.ALPHA"),
        ("ui", "extra.PNG"),
    ] {
        let path = root.join(dir).join(name);
        fs::write(&path, b"unexpected")?;
        let err = sync(root, Mode::Check).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
        fs::remove_file(path)?;
    }
    Ok(())
}

#[test]
fn read_only_variant_does_not_leave_a_partly_updated_set() -> Result<()> {
    let tmp = fixture()?;
    let root = tmp.path();
    let menu = root.join("menu-icons");
    sync(root, Mode::Write)?;
    let mask = menu.join("new-folder.alpha");
    let dark = root.join("ui/newfolder-on-dark.png");
    let light = root.join("ui/newfolder-on-light.png");
    let before = (fs::read(&mask)?, fs::read(&dark)?);
    let original = fs::metadata(&light)?.permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&light, read_only)?;
    // 只读文件与预期一致时，正常构建无需写权限。
    assert_eq!(sync(root, Mode::Write)?, 0);
    fs::copy(menu.join("minus.svg"), menu.join("new-folder.svg"))?;
    let result = sync(root, Mode::Write);
    fs::set_permissions(&light, original)?;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("newfolder-on-light.png"));
    assert_eq!((fs::read(&mask)?, fs::read(&dark)?), before);
    #[cfg(windows)]
    {
        // 允许读取但不允许重命名的打开方式（比如图片查看器占用了浅色版）。
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = fs::File::options().read(true).share_mode(1).open(&light)?;
        assert!(sync(root, Mode::Write).is_err());
        assert_eq!((fs::read(mask)?, fs::read(dark)?), before);
    }
    assert_eq!(sync(root, Mode::Write)?, 3);
    Ok(())
}

#[test]
fn check_never_writes_and_sync_repairs_only_stale_outputs() -> Result<()> {
    let tmp = fixture()?;
    let root = tmp.path();
    let menu = root.join("menu-icons/new-folder.alpha");
    let ui = root.join("ui/newfolder-on-dark.png");
    assert!(sync(root, Mode::Check).is_err());
    assert!(!menu.exists() && !root.join("ui").exists());
    assert!(sync(root, Mode::Write)? > 0);
    let mask = fs::read(&menu)?;
    let png = fs::read(&ui)?;
    let mut reader = png::Decoder::new(Cursor::new(&png)).read_info()?;
    let mut rgba = vec![0; mask.len() * 4];
    let frame = reader.next_frame(&mut rgba)?;
    assert_eq!((frame.width, frame.height), (48, 48));
    for (&pixel, &a) in rgba.as_chunks::<4>().0.iter().zip(&mask) {
        assert_eq!(pixel, [0x9A, 0x9A, 0xA6, a]);
    }

    let untouched = root.join("ui/newfolder-on-light.png");
    fs::File::options()
        .write(true)
        .open(&untouched)?
        .set_modified(std::time::UNIX_EPOCH)?;
    fs::remove_file(&menu)?;
    fs::write(&ui, b"bad png")?;
    assert!(sync(root, Mode::Check).is_err());
    assert!(!menu.exists());
    assert_eq!(fs::read(&ui)?, b"bad png");
    assert_eq!(sync(root, Mode::Write)?, 2);
    assert_eq!(fs::read(menu)?, mask);
    assert_eq!(fs::read(ui)?, png);
    assert_eq!(sync(root, Mode::Write)?, 0);
    assert_eq!(sync(root, Mode::Check)?, 0);
    assert_eq!(fs::metadata(untouched)?.modified()?, std::time::UNIX_EPOCH);
    Ok(())
}

#[test]
fn source_changes_are_validated_before_writing_any_variant() -> Result<()> {
    let tmp = fixture()?;
    let root = tmp.path();
    let menu = root.join("menu-icons");
    sync(root, Mode::Write)?;
    let original = fs::read(menu.join("new-folder.alpha"))?;
    fs::copy(menu.join("minus.svg"), menu.join("new-folder.svg"))?;
    let last = menu.join("zap.svg");
    let saved = fs::read(&last)?;
    fs::remove_file(&last)?;
    assert!(sync(root, Mode::Write)
        .unwrap_err()
        .to_string()
        .contains("zap.svg"));
    fs::write(&last, b"broken")?;
    assert!(sync(root, Mode::Write).is_err());
    fs::write(&last, saved)?;
    let extra = menu.join("unregistered.svg");
    fs::copy(&last, &extra)?;
    assert!(sync(root, Mode::Write).is_err());
    fs::remove_file(extra)?;
    assert_eq!(fs::read(menu.join("new-folder.alpha"))?, original);
    assert!(sync(root, Mode::Check).is_err());
    // 一个菜单蒙版和深、浅两张历史别名 PNG。
    assert_eq!(sync(root, Mode::Write)?, 3);
    assert_eq!(sync(root, Mode::Check)?, 0);
    Ok(())
}
