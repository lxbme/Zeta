use std::fs;

use anyhow::Result;
use serde_json::json;
use zeta_theme::{Layout, Scene, Snapshot, ThemeDocument};
use zeta_types::ThemeConfig;

#[test]
fn scene_overrides_and_retained_placements_are_independent() -> Result<()> {
    let base = ThemeConfig::preset("tokyo-night");
    let mut doc: ThemeDocument = serde_json::from_value(json!({
        "version": 1, "name": "测试配置", "layout": "v1", "base": base,
        "styles": {"grid":{"background":"#00112233"}, "semantic":{"semantic_hint_timeout_ms":0}},
        "portraits": [{
            "id":1, "asset":"assets/img.png", "visible":true, "z":1,
            "scenes":["bar","semantic"],
            "placements":{
                "bar":{"anchor":"top-right","dx":0,"dy":0,"width":96,"opacity":1},
                "semantic":{"anchor":"top-left","dx":32,"dy":39,"width":72,"opacity":0.5},
                "voice":{"anchor":"bottom-center","dx":-8,"dy":2,"width":32,"opacity":0.3}
            }
        }]
    }))?;
    doc.validate()?;
    assert_eq!(doc.resolve(Scene::Grid).background, "#00112233");
    assert_eq!(doc.resolve(Scene::Bar).background, "#1a1b26f0");
    assert_eq!(doc.resolve(Scene::Semantic).semantic_hint_timeout_ms, 0);
    doc.base.font_size = 20.0;
    assert_eq!(doc.resolve(Scene::Grid).font_size, 20.0);
    doc.portraits[0].scenes.remove(1);
    let mut restored: ThemeDocument = serde_json::from_slice(&serde_json::to_vec(&doc)?)?;
    restored.portraits[0].scenes.push(Scene::Semantic);
    restored.validate()?;
    let placements = &restored.portraits[0].placements;
    assert_eq!(placements[&Scene::Semantic].dx, 32);
    assert_eq!(placements[&Scene::Semantic].dy, 39);
    assert_eq!(placements[&Scene::Semantic].opacity, 0.5);
    assert_eq!(placements[&Scene::Bar].width, 96);
    assert_eq!(placements[&Scene::Voice].dx, -8);
    Ok(())
}

#[test]
fn legacy_toml_preserves_preset_inheritance_and_unusual_but_safe_values() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("custom.toml");
    assert_eq!(Snapshot::load(&path)?.doc.base.preset, "macos-light");
    fs::write(
        &path,
        "preset='minimal-light'\nfont_size=20.0\nhint_timeout_ms=9000\n",
    )?;
    let snapshot = Snapshot::load(&path)?;
    assert_eq!(snapshot.doc.layout, Layout::Legacy);
    assert_eq!(snapshot.doc.base.background, "#eff1f5f2");
    assert_eq!(snapshot.doc.base.font_size, 20.0);
    assert_eq!(snapshot.doc.base.hint_timeout_ms, 9000);
    assert!(snapshot.assets.is_empty());
    Ok(())
}

#[test]
fn invalid_scene_fields_and_unsafe_legacy_values_are_rejected() -> Result<()> {
    let mut doc = ThemeDocument::legacy(ThemeConfig::default());
    for (key, value) in [
        ("font_size", json!(-1)),
        ("font_size", json!("12")),
        ("tab_picker_layout", json!("grid")),
        ("unknown", json!(true)),
        ("border_width", json!(17)),
        ("padding_y", json!(129)),
        ("semantic_hint_timeout_ms", json!(86400001)),
        ("accent_color", json!("#你abc")),
    ] {
        doc.styles.insert(
            Scene::Voice,
            [(key.to_string(), value)].into_iter().collect(),
        );
        let error = doc.validate().expect_err("invalid override accepted");
        assert!(
            format!("{error:#}").contains(key),
            "missing {key} in {error:#}"
        );
    }
    let root = tempfile::tempdir()?;
    let path = root.path().join("theme.toml");
    for body in [
        "font_size = nan",
        "padding_x = -1.0",
        "background='bad'",
        "[zeta_theme]\nversion=1\nid='../a'\nrev='b'",
    ] {
        fs::write(&path, body)?;
        assert!(Snapshot::load(&path).is_err(), "{body}");
    }
    Ok(())
}

#[test]
fn manifests_reject_ambiguous_layers_and_missing_placements() -> Result<()> {
    let layer = json!({
        "id":1, "asset":"assets/img.png", "visible":true, "z":1,
        "scenes":["bar"], "placements":{"bar":{"anchor":"top-right","dx":0,"dy":0,"width":96,"opacity":1}}
    });
    let valid = json!({
        "version":1, "name":"测试配置", "layout":"v1", "base":ThemeConfig::default(),
        "styles":{}, "portraits":[layer]
    });
    for (ptr, invalid) in [
        ("/version", json!(2)),
        ("/name", json!("  ")),
        ("/portraits/0/z", json!(0)),
        ("/portraits/0/scenes", json!(["bar", "bar"])),
        ("/portraits/0/scenes", json!(["grid"])),
        ("/portraits/0/placements/bar/dx", json!(-351)),
        ("/portraits/0/placements/bar/width", json!(193)),
        ("/portraits/0/placements/bar/opacity", json!(2)),
        ("/portraits/0/placements/bar/anchor", json!("left")),
        ("/portraits/0/asset", json!("assets/../img.png")),
        ("/portraits/0/asset", json!("assets/CON.png")),
        ("/portraits", json!([layer, layer])),
        ("/portraits", json!(vec![&layer; 9])),
    ] {
        let mut value = valid.clone();
        *value.pointer_mut(ptr).unwrap() = invalid;
        let doc: ThemeDocument = serde_json::from_value(value)?;
        assert!(doc.validate().is_err(), "{ptr}");
    }
    let mut value = valid;
    value["base"]["foreign"] = json!(true);
    assert!(serde_json::from_value::<ThemeDocument>(value).is_err());
    Ok(())
}

#[test]
fn runtime_uses_the_pinned_revision_and_active_base_or_reports_missing_assets() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("custom.toml");
    let id = "0123456789abcdef0123456789abcdef";
    let rev = "00000000000000000000000000000001";
    let folder = root.path().join("themes").join(id).join(rev);
    fs::create_dir_all(folder.join("assets"))?;
    fs::write(
        &path,
        format!("font_size=21.0\n[zeta_theme]\nversion=1\nid='{id}'\nrev='{rev}'\n"),
    )?;
    let doc = json!({
        "version":1, "name":"测试配置", "layout":"v1", "base":ThemeConfig::default(),
        "styles":{"grid":{"font_size":12}}, "portraits":[{
            "id":1, "asset":"assets/img.png", "visible":true, "z":-1,
            "scenes":["bar"], "placements":{"bar":{"anchor":"top-right","dx":0,"dy":0,"width":96,"opacity":1}}
        }]
    });
    fs::write(folder.join("theme.json"), serde_json::to_vec(&doc)?)?;
    assert!(Snapshot::load(&path).is_err());
    assert_eq!(Snapshot::load_base(&path)?.doc.base.font_size, 21.0);
    let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([12, 34, 56, 78]));
    let asset = folder.join("assets/img.png");
    image.save(&asset)?;
    let snapshot = Snapshot::load(&path)?;
    assert_eq!(snapshot.doc.layout, Layout::V1);
    assert_eq!(snapshot.doc.resolve(Scene::Bar).font_size, 21.0);
    assert_eq!(snapshot.doc.resolve(Scene::Grid).font_size, 12.0);
    assert_eq!(snapshot.assets["assets/img.png"], image);
    image::RgbaImage::new(2049, 1).save(&asset)?;
    assert!(Snapshot::load(&path).is_err());
    #[cfg(unix)]
    {
        fs::remove_file(&asset)?;
        let outside = root.path().join("outside.png");
        image.save(&outside)?;
        std::os::unix::fs::symlink(&outside, &asset)?;
        assert!(Snapshot::load(&path).is_err());
        fs::remove_file(&asset)?;
        fs::remove_dir(folder.join("assets"))?;
        std::os::unix::fs::symlink(root.path(), folder.join("assets"))?;
        image.save(root.path().join("img.png"))?;
        assert!(Snapshot::load(&path).is_err());
    }
    Ok(())
}
