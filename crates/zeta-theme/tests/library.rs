#![cfg(feature = "library")]

use std::{
    fs,
    io::{Cursor, Write},
    sync::Barrier,
};

use anyhow::Result;
use image::{ImageFormat, Rgba, RgbaImage};
use zeta_theme::{
    Layout, Placement, Portrait, Scene, Snapshot, ThemeDocument,
    library::{Bundle, Library, normalize_image},
};
use zeta_types::ThemeConfig;
use zip::{ZipWriter, write::SimpleFileOptions};

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_pixel(width, height, Rgba([50, 100, 150, 200]));
    let mut data = Cursor::new(Vec::new());
    image.write_to(&mut data, ImageFormat::Png).unwrap();
    data.into_inner()
}

fn sample() -> Bundle {
    let mut doc = ThemeDocument::legacy(ThemeConfig::preset("macos-dark"));
    doc.layout = Layout::V1;
    doc.name = "测试配置".into();
    doc.portraits.push(Portrait {
        id: 1,
        visible: true,
        asset: "assets/img.png".into(),
        z: 1,
        scenes: vec![Scene::Bar, Scene::Semantic],
        placements: [
            (Scene::Bar, Placement::default()),
            (
                Scene::Semantic,
                Placement {
                    dx: 32,
                    dy: 39,
                    width: 60,
                    opacity: 0.5,
                    ..Placement::default()
                },
            ),
        ]
        .into(),
    });
    Bundle {
        doc,
        files: [("assets/img.png".into(), png(1, 2))].into(),
    }
}

#[test]
fn save_does_not_apply_and_only_an_explicit_switch_allows_deletion() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("custom/profile.toml");
    let library = Library::new(path.clone());
    let mut bundle = sample();
    assert!(library.list()?.is_empty());
    assert!(library.active()?.is_none());
    let original = library.save(None, &bundle)?;
    assert!(!path.exists());
    library.apply(&original)?;
    let before = fs::read(&path)?;
    bundle.doc.name = "新版".into();
    bundle.doc.base.font_size = 20.0;
    let updated = library.save(Some(&original), &bundle)?;
    assert_eq!(updated.id, original.id);
    assert_ne!(updated.rev, original.rev);
    assert_eq!(fs::read(&path)?, before);
    let reopened = Library::new(path.clone());
    assert_eq!(reopened.list()?, std::slice::from_ref(&updated));
    assert_eq!(reopened.active()?, Some(original.clone()));
    assert_eq!(
        reopened
            .snapshot(&updated.id, &updated.rev)?
            .doc
            .base
            .font_size,
        20.0
    );
    assert_eq!(Snapshot::load(&path)?.doc.name, "测试配置");
    assert!(reopened.apply(&original).is_err());
    assert!(reopened.save(Some(&original), &bundle).is_err());
    assert!(reopened.delete(&original).is_err());
    assert!(reopened.delete(&updated).is_err());
    reopened.apply(&updated)?;
    let current = Snapshot::load(&path)?;
    assert_eq!(current.doc.name, "新版");
    assert_eq!(current.doc.base.font_size, 20.0);
    assert_eq!(current.doc.portraits[0].placements[&Scene::Semantic].dy, 39);
    assert_eq!(
        current.assets["assets/img.png"].as_raw(),
        &[50, 100, 150, 200, 50, 100, 150, 200]
    );
    let copy = reopened.save(None, &bundle)?;
    assert_eq!(copy.name, "新版 2");
    assert_ne!(copy.id, updated.id);
    let copy = reopened.save(Some(&copy), &bundle)?;
    assert_eq!(copy.name, "新版 2");
    let same = reopened.save(Some(&updated), &bundle)?;
    assert_eq!(same.name, "新版");
    reopened.apply(&copy)?;
    reopened.delete(&same)?;
    assert_eq!(reopened.list()?, std::slice::from_ref(&copy));
    fs::write(&path, "preset='tokyo-night'")?;
    assert!(reopened.active()?.is_none());
    reopened.delete(&copy)?;
    assert!(library.list()?.is_empty());
    Ok(())
}

#[test]
fn broken_or_missing_assets_never_change_the_active_theme() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("theme.toml");
    let library = Library::new(path.clone());
    let mut bundle = sample();
    let good = library.save(None, &bundle)?;
    library.apply(&good)?;
    let before = fs::read(&path)?;
    let bad = library.save(None, &bundle)?;
    let image_path = dir
        .path()
        .join("themes")
        .join(&bad.id)
        .join(&bad.rev)
        .join("assets/img.png");
    fs::remove_file(image_path)?;
    assert!(library.apply(&bad).is_err());
    assert!(library.read(&bad.id, &bad.rev).is_err());
    assert!(library.snapshot(&bad.id, &bad.rev).is_err());
    bundle.files.clear();
    assert!(library.save(Some(&good), &bundle).is_err());
    assert!(library.read("../outside", &good.rev).is_err());
    assert!(library.read(&good.id, "../../").is_err());
    assert_eq!(library.active()?, Some(good));
    assert_eq!(fs::read(&path)?, before);
    Ok(())
}

#[test]
fn concurrent_editors_cannot_both_publish_over_the_same_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("theme.toml");
    let library = Library::new(path.clone());
    let saved = library.save(None, &sample())?;
    let barrier = Barrier::new(2);
    let save = |font_size| {
        let mut bundle = sample();
        bundle.doc.base.font_size = font_size;
        barrier.wait();
        Library::new(path.clone()).save(Some(&saved), &bundle)
    };
    let (one, two) = std::thread::scope(|scope| {
        let first = scope.spawn(|| save(15.0));
        let second = save(19.0);
        (first.join().unwrap(), second)
    });
    assert_ne!(one.is_ok(), two.is_ok());
    let (entry, size) = if let Ok(entry) = one {
        (entry, 15.0)
    } else {
        (two?, 19.0)
    };
    assert_eq!(library.list()?, std::slice::from_ref(&entry));
    assert_eq!(
        library.read(&entry.id, &entry.rev)?.doc.base.font_size,
        size
    );
    Ok(())
}

#[test]
fn package_round_trip_preserves_each_scene_and_shares_image_bytes() -> Result<()> {
    let mut bundle = sample();
    let mut second = bundle.doc.portraits[0].clone();
    second.id = 2;
    second.z = -1;
    second.scenes.clear();
    bundle.doc.portraits.push(second);
    bundle.doc.styles.insert(
        Scene::Grid,
        [("font_size".into(), 20.into())].into_iter().collect(),
    );
    let archive = bundle.export()?;
    let mut zip = zip::ZipArchive::new(Cursor::new(&archive))?;
    assert_eq!(zip.len(), 2, "shared portraits should store one image");
    for i in 0..zip.len() {
        let file = zip.by_index(i)?;
        assert_eq!(file.compression(), zip::CompressionMethod::Deflated);
        assert!(file.name() == "theme.json" || file.name().ends_with(".png"));
    }
    let restored = Bundle::import(&archive)?;
    assert_eq!(restored.doc.resolve(Scene::Grid).font_size, 20.0);
    assert_eq!(restored.doc.portraits[0].placements[&Scene::Bar].dx, 0);
    assert_eq!(
        restored.doc.portraits[0].placements[&Scene::Semantic].dx,
        32
    );
    assert_eq!(restored.doc.portraits[1].z, -1);
    assert_eq!(restored.files, bundle.files);
    assert_eq!(
        serde_json::to_value(restored.doc)?,
        serde_json::to_value(bundle.doc)?
    );
    Ok(())
}

#[test]
fn old_toml_import_only_uses_declared_theme_fields_and_ignores_local_ids() -> Result<()> {
    let legacy = b"preset='minimal-light'\nfont_size=20.0\nhint_timeout_ms=9000\n[zeta_theme]\nid='../../other'\nrev='1'";
    let theme = Bundle::import(legacy)?;
    assert_eq!(theme.doc.layout, Layout::Legacy);
    assert_eq!(theme.doc.base.background, "#eff1f5f2");
    assert_eq!(theme.doc.base.font_size, 20.0);
    assert!(theme.files.is_empty());
    let again = Bundle::import(&theme.export()?)?;
    assert_eq!(again.doc.layout, Layout::Legacy);
    assert_eq!(again.doc.base.hint_timeout_ms, 9000);
    for body in [
        "",
        "[other]\ntag=1",
        "font_size=nan",
        "[zeta_theme]\nversion=1",
    ] {
        assert!(Bundle::import(body.as_bytes()).is_err(), "{body}");
    }
    Ok(())
}

fn zip(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, body) in files {
        writer.start_file(name, SimpleFileOptions::default())?;
        writer.write_all(body)?;
    }
    Ok(writer.finish()?.into_inner())
}

#[test]
fn packages_reject_traversal_links_extra_files_and_ambiguous_names() -> Result<()> {
    let bundle = sample();
    let doc = serde_json::to_vec(&bundle.doc)?;
    let png = &bundle.files["assets/img.png"];
    let mut linked = zip(&[("theme.json", &doc), ("assets/img.png", png)])?;
    assert!(Bundle::import(&linked).is_ok());
    for path in [
        "../img.png",
        "assets/../img.png",
        "/img.png",
        "C:/img.png",
        "assets/a\\b.png",
        "assets/more/a.png",
        "assets/img.svg",
    ] {
        let mut bad = bundle.doc.clone();
        bad.portraits[0].asset = path.into();
        let bytes = zip(&[("theme.json", &serde_json::to_vec(&bad)?), (path, png)])?;
        assert!(Bundle::import(&bytes).is_err(), "{path}");
    }
    // Keep the same valid PNG payload and mark the last entry as a Unix symlink.
    let offset = linked.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    linked[offset + 5] = 3;
    linked[offset + 38..offset + 42].copy_from_slice(&(0o120777u32 << 16).to_le_bytes());
    assert!(Bundle::import(&linked).is_err());
    assert!(Bundle::import(&zip(&[("theme.json", &doc)])?).is_err());
    let mut duplicate = zip(&[
        ("theme.json", &doc),
        ("assets/img.png", png),
        ("assets/Img.png", png),
    ])?;
    assert!(Bundle::import(&duplicate).is_err());
    // The ZIP reader's name index coalesces exact duplicates. Turn case-only
    // aliases into identical names in both the local and central directories.
    while let Some(start) = duplicate.windows(7).position(|w| w == b"Img.png") {
        duplicate[start] = b'i';
    }
    assert!(Bundle::import(&duplicate).is_err());
    // A single-disk package must not have two conflicting file counts.
    let footer = duplicate.len() - 22;
    duplicate[footer + 10..footer + 12].copy_from_slice(&2u16.to_le_bytes());
    assert!(Bundle::import(&duplicate).is_err());
    let mut bad_doc = bundle.doc;
    bad_doc.version += 1;
    let bad = zip(&[
        ("theme.json", &serde_json::to_vec(&bad_doc)?),
        ("assets/img.png", png),
    ])?;
    assert!(Bundle::import(&bad).is_err());
    Ok(())
}

#[test]
fn package_budgets_cover_expansion_and_total_rgba_not_just_compressed_bytes() -> Result<()> {
    let mut bundle = sample();
    let doc = serde_json::to_vec(&bundle.doc)?;
    let mut oversized = doc.clone();
    oversized.resize(128 * 1024 + 1, b' ');
    let bytes = zip(&[
        ("theme.json", &oversized),
        ("assets/img.png", &bundle.files["assets/img.png"]),
    ])?;
    assert!(Bundle::import(&bytes).is_err());
    let mut bytes = bundle.export()?;
    bytes.resize(16 * 1024 * 1024 + 1, 0);
    assert!(Bundle::import(&bytes).is_err());
    let mut second = bundle.doc.portraits[0].clone();
    second.id = 2;
    second.z = -1;
    second.asset = "assets/other.png".into();
    bundle.doc.portraits.push(second);
    bundle
        .files
        .insert("assets/other.png".into(), png(2048, 2048));
    assert!(bundle.snapshot().is_err());
    assert!(bundle.export().is_err());
    let bytes = zip(&[
        ("theme.json", &serde_json::to_vec(&bundle.doc)?),
        ("assets/img.png", &bundle.files["assets/img.png"]),
        ("assets/other.png", &bundle.files["assets/other.png"]),
    ])?;
    assert!(Bundle::import(&bytes).is_err());
    Ok(())
}

#[test]
fn normalize_static_png_jpeg_webp_and_strip_metadata_but_reject_animation() -> Result<()> {
    let rgb = image::RgbImage::from_pixel(3, 2, image::Rgb([1, 2, 3]));
    for format in [ImageFormat::Jpeg, ImageFormat::WebP] {
        let mut source = Cursor::new(Vec::new());
        rgb.write_to(&mut source, format)?;
        let encoded = normalize_image(&source.into_inner())?;
        assert_eq!(image::guess_format(&encoded)?, ImageFormat::Png);
        assert_eq!(
            image::load_from_memory(&encoded)?.to_rgba8().dimensions(),
            (3, 2)
        );
    }
    for animated in [true, false] {
        let mut input = Vec::new();
        let mut encoder = png::Encoder::new(&mut input, 2, 1);
        encoder.add_text_chunk("Author".into(), "private-test".into())?;
        if animated {
            encoder.set_animated(2, 0)?;
        }
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&[1, 2])?;
        if animated {
            writer.write_image_data(&[3, 4])?;
        }
        writer.finish()?;
        let normalized = normalize_image(&input);
        if animated {
            assert!(normalized.is_err());
        } else {
            assert!(!normalized?.windows(12).any(|w| w == b"private-test"));
        }
    }
    assert!(normalize_image(b"<svg/>").is_err());
    assert!(normalize_image(&png(2049, 1)).is_err());
    let mut truncated = png(2, 2);
    truncated.pop();
    assert!(normalize_image(&truncated).is_err());
    Ok(())
}

#[test]
fn normalizing_a_camera_jpeg_preserves_its_display_orientation() -> Result<()> {
    use image::{ImageEncoder, codecs::jpeg::JpegEncoder};
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new(&mut bytes);
    // Little-endian TIFF with a single orientation tag (6 = rotate 90°).
    encoder.set_exif_metadata(vec![
        73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ])?;
    encoder.encode_image(&image::RgbImage::new(4, 3))?;
    let normalized = normalize_image(&bytes)?;
    assert_eq!(
        image::load_from_memory(&normalized)?
            .to_rgba8()
            .dimensions(),
        (3, 4)
    );
    Ok(())
}
