use image::{Rgba, RgbaImage};
use zeta_capsule::{
    PopupContent, ThemeFrame, hint_timeout, render_capsule_argb, render_theme, scene_for, style_for,
};
use zeta_frontend::popup::voice::VoiceCapsule;
use zeta_theme::{Layout, Placement, Portrait, Scene, Snapshot, ThemeDocument};
use zeta_types::{Candidate, CandidateLang, CandidateSource, ThemeConfig};

fn candidates(grid: bool) -> PopupContent {
    PopupContent::Candidates {
        composition: None,
        candidates: ["月光", "月亮", "月色", "月影", "月台", "月球"]
            .into_iter()
            .map(|text| Candidate {
                text: text.into(),
                raw_input: "yue".into(),
                lang: CandidateLang::Chinese,
                score: 1.0,
                source: CandidateSource::Rime,
                comment: None,
            })
            .collect(),
        selected_index: 1,
        page_label: Some("1/3".into()),
        show_page_keys: true,
        grid,
    }
}

fn semantic() -> PopupContent {
    PopupContent::from_hint("语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)", true)
}

fn scenes() -> [PopupContent; 5] {
    [
        candidates(false),
        candidates(true),
        PopupContent::from_hint("月光 (Tab→月亮 · Alt+BS撤回)", false),
        semantic(),
        PopupContent::Voice(VoiceCapsule::Recording {
            levels: [4; 21],
            seconds: 12,
            remaining: 108,
            local: true,
            preview: "月光".into(),
        }),
    ]
}

fn theme() -> Snapshot {
    let mut doc = ThemeDocument::legacy(ThemeConfig::default());
    doc.layout = Layout::V1;
    Snapshot {
        doc,
        assets: Default::default(),
    }
}

fn portrait(snapshot: &mut Snapshot, z: i32, scene: Scene, pos: Placement, rgba: [u8; 4]) {
    let id = 1 + snapshot.doc.portraits.len() as u32;
    let asset = format!("assets/{id}.png");
    snapshot
        .assets
        .insert(asset.clone(), RgbaImage::from_pixel(2, 2, Rgba(rgba)));
    snapshot.doc.portraits.push(Portrait {
        id,
        asset,
        z,
        visible: true,
        scenes: vec![scene],
        placements: [(scene, pos)].into(),
    });
}

fn pixel(frame: &ThemeFrame, x: i32, y: i32) -> [u8; 4] {
    let i = ((y * frame.pixel_width + x) * 4) as usize;
    frame.pixels[i..i + 4].try_into().unwrap()
}

#[test]
fn voice_is_routed_before_expanding_segments_and_privacy_is_never_decorated() {
    assert_eq!(
        scenes().each_ref().map(scene_for),
        [
            Some(Scene::Bar),
            Some(Scene::Grid),
            Some(Scene::Stream),
            Some(Scene::Semantic),
            Some(Scene::Voice)
        ]
    );
    let mut t = theme();
    for scene in [Scene::Voice, Scene::Stream] {
        portrait(
            &mut t,
            1 + scene as i32,
            scene,
            Placement::default(),
            [200, 0, 100, 255],
        );
    }
    for state in [
        VoiceCapsule::Waiting {
            frame: 1,
            local: false,
            preview: String::new(),
        },
        VoiceCapsule::Confirm,
        VoiceCapsule::Error("错误".into()),
        VoiceCapsule::Retry("重试".into()),
    ] {
        let content = PopupContent::Voice(state);
        assert_eq!(scene_for(&content), Some(Scene::Voice));
        assert!(render_theme(&t, &content, 120).unwrap().bare[1] > 0);
    }
    let privacy = PopupContent::from_hint("隐私", false);
    assert_eq!(scene_for(&privacy), None);
    assert_eq!(scene_for(&PopupContent::Hidden), None);
    let plain = render_theme(&theme(), &privacy, 120).unwrap();
    let styled = render_theme(&t, &privacy, 120).unwrap();
    assert!(plain.pixels == styled.pixels);
    assert_eq!(
        render_theme(&t, &PopupContent::Hidden, 120).unwrap().pixels,
        [0; 4]
    );
}

#[test]
fn decorations_never_change_the_caret_anchor_or_the_bare_pixels_at_fractional_scale() {
    let mut t = theme();
    let content = candidates(false);
    for (i, anchor) in ["top-left", "bottom-right"].iter().enumerate() {
        portrait(
            &mut t,
            i as i32 + 1,
            Scene::Bar,
            Placement {
                anchor: anchor.to_string(),
                dx: if i == 0 { -57 } else { 43 },
                dy: if i == 0 { -21 } else { 34 },
                width: 97,
                ..Default::default()
            },
            [100, 25, 90, 255],
        );
    }
    for scale in [120, 150, 160, 180, 240] {
        let plain = render_theme(&theme(), &content, scale).unwrap();
        let art = render_theme(&t, &content, scale).unwrap();
        let [x, y, w, h] = art.bare_pixels;
        assert!(x > 0 && y > 0 && w + x < art.pixel_width && h + y < art.pixel_height);
        assert_eq!([w, h], [plain.pixel_width, plain.pixel_height]);
        assert_eq!(art.panel[0] - art.bare[0], plain.panel[0]);
        assert_eq!(art.panel[1] - art.bare[1], plain.panel[1]);
        for row in 0..h {
            let start = (((y + row) * art.pixel_width + x) * 4) as usize;
            let src = (row * w * 4) as usize;
            let len = (w * 4) as usize;
            assert!(art.pixels[start..start + len] == plain.pixels[src..src + len]);
        }
    }
}

#[test]
fn semantic_top_center_foreground_covers_every_bar_pixel_including_glyphs() {
    let mut t = theme();
    t.doc.base.background = "#ffffff".into();
    let pos = Placement {
        anchor: "top-center".into(),
        dx: 32,
        dy: 39,
        width: 97,
        opacity: 1.,
    };
    let bare = render_theme(&t, &semantic(), 120).unwrap();
    portrait(&mut t, 1, Scene::Semantic, pos, [255, 0, 87, 255]);
    let front = render_theme(&t, &semantic(), 120).unwrap();
    t.doc.portraits[0].z = -1;
    let back = render_theme(&t, &semantic(), 120).unwrap();
    let [x, y, w, h] = front.panel;
    let left = x + (w - 97) / 2 + 32;
    for row in y..y + h.min(39) {
        for col in left + 1..left + 96 {
            assert_eq!(
                pixel(&front, col, row),
                [87, 0, 255, 255],
                "uncovered at ({col}, {row})"
            );
            let original = pixel(&bare, col - front.bare[0], row - front.bare[1]);
            if original[3] == 255 {
                assert_eq!(pixel(&back, col, row), original);
            }
        }
    }
}

#[test]
fn placement_and_visibility_are_scene_local() {
    let mut t = theme();
    portrait(
        &mut t,
        1,
        Scene::Semantic,
        Placement {
            dy: 39,
            ..Default::default()
        },
        [220, 30, 0, 255],
    );
    let stream = PopupContent::from_hint("月光 (Tab→月亮 · Alt+BS撤回)", false);
    let layer = &mut t.doc.portraits[0];
    layer.scenes.push(Scene::Stream);
    layer.placements.insert(
        Scene::Stream,
        Placement {
            anchor: "bottom-left".into(),
            dy: 16,
            ..Default::default()
        },
    );
    let lower = render_theme(&t, &stream, 120).unwrap();
    let upper = render_theme(&t, &semantic(), 120).unwrap();
    assert_eq!(lower.bare[1], 0);
    assert_eq!(lower.height - lower.panel[1] - lower.panel[3], 112);
    assert_eq!(upper.panel[1], 96 - 39);

    t.doc.portraits[0]
        .placements
        .get_mut(&Scene::Stream)
        .unwrap()
        .dx = -40;
    assert!(render_theme(&t, &semantic(), 120).unwrap().pixels == upper.pixels);
    t.doc.portraits[0].scenes.clear();
    let plain = render_theme(&t, &stream, 120).unwrap();
    assert_eq!(plain.height, lower.bare[3]);
    t.doc.portraits[0].scenes.push(Scene::Stream);
    t.doc.portraits[0].visible = false;
    assert!(render_theme(&t, &stream, 120).unwrap().pixels == plain.pixels);
}

#[test]
fn v1_spacing_changes_all_five_scenes_and_legacy_retains_exact_pixels() {
    for content in scenes() {
        for scale in [120, 150, 160, 180, 240] {
            let mut t = theme();
            let normal = render_theme(&t, &content, scale).unwrap();
            t.doc.base.padding_x = 22.;
            let wider = render_theme(&t, &content, scale).unwrap();
            assert!(
                wider.panel[2] > normal.panel[2],
                "horizontal padding for {content:?} at {scale}"
            );
            t.doc.base.padding_y = 14.;
            let taller = render_theme(&t, &content, scale).unwrap();
            assert!(
                taller.panel[3] > wider.panel[3],
                "vertical padding for {content:?} at {scale}"
            );
            assert_eq!(wider.panel[2], taller.panel[2]);
            t.doc.base.item_gap = 20.;
            let spaced = render_theme(&t, &content, scale).unwrap();
            assert!(
                spaced.panel[2] > taller.panel[2],
                "gap for {content:?} at {scale}"
            );

            t.doc.layout = Layout::Legacy;
            let legacy = render_theme(&t, &content, scale).unwrap();
            let (w, h, pw, ph, bytes) = render_capsule_argb(&t.doc.base, &content, scale).unwrap();
            assert_eq!(
                [w, h, pw, ph],
                [
                    legacy.width,
                    legacy.height,
                    legacy.pixel_width,
                    legacy.pixel_height
                ]
            );
            assert_eq!(legacy.bare, [0, 0, w, h]);
            assert!(legacy.pixels == bytes);
        }
    }
}

#[test]
fn all_six_anchors_track_panel_edges_at_fractional_scale_and_ignore_page_dots() {
    let mut t = theme();
    let mut grid = candidates(true);
    let plain = render_theme(&t, &grid, 120).unwrap();
    let [_, top, _, height] = plain.panel;
    assert_eq!(plain.height - top - height, 17);
    grid.set_heading(Some("yu mo".into()));
    let headed = render_theme(&t, &grid, 120).unwrap();
    assert!(headed.panel[3] > height);
    assert_eq!(headed.height - headed.panel[1] - headed.panel[3], 12);

    portrait(
        &mut t,
        1,
        Scene::Grid,
        Placement::default(),
        [230, 0, 50, 255],
    );
    t.assets.insert(
        "assets/1.png".into(),
        RgbaImage::from_pixel(3, 4, Rgba([230, 0, 50, 255])),
    );
    for edge in ["top", "bottom"] {
        for (side, f) in [("left", 0.), ("center", 0.5), ("right", 1.)] {
            t.doc.portraits[0].placements.insert(
                Scene::Grid,
                Placement {
                    anchor: format!("{edge}-{side}"),
                    width: 192,
                    dx: -15,
                    dy: 10,
                    opacity: 1.,
                },
            );
            for scale in [120, 150, 160, 180, 240] {
                let frame = render_theme(&t, &grid, scale).unwrap();
                let s = f64::from(scale) / 120.;
                let [x, y, w, h] = frame.panel;
                let left = f64::from(x - 15) + f64::from(w - 144) * f;
                let top = f64::from(y + 10 + if edge == "top" { -192 } else { h });
                let px = |x: f64| (x * s).floor() as i32;
                for (l, t) in [(left + 1., top + 1.), (left + 143., top + 191.)] {
                    assert_eq!(
                        pixel(&frame, px(l), px(t)),
                        [50, 0, 230, 255],
                        "{side} {edge} {scale}"
                    );
                }
                assert_eq!(
                    frame.pixel_width,
                    (f64::from(frame.width) * s).ceil() as i32
                );
                assert_eq!(
                    frame.pixel_height,
                    (f64::from(frame.height) * s).ceil() as i32
                );
                assert_eq!(
                    frame.pixels.len(),
                    (frame.pixel_width * frame.pixel_height * 4) as usize
                );
                assert_eq!(frame.panel[0], frame.bare[0] + 10);
                assert_eq!(frame.panel[1], frame.bare[1] + 6);
            }
        }
    }
}

#[test]
fn compositing_sorts_all_depths_and_reloads_images_with_the_same_name() {
    let mut t = theme();
    t.doc.base.shadow = false;
    t.doc.base.background = "#ffffff80".into();
    let pos = Placement {
        anchor: "top-left".into(),
        dx: 8,
        dy: 12,
        ..Placement::default()
    };
    for (z, rgba, opacity) in [
        (2, [255, 0, 0, 128], 0.5),
        (-1, [0, 255, 0, 255], 1.),
        (-2, [128, 128, 128, 255], 1.),
        (1, [0, 0, 255, 128], 1.),
    ] {
        portrait(
            &mut t,
            z,
            Scene::Semantic,
            Placement {
                opacity,
                ..pos.clone()
            },
            rgba,
        );
    }
    let front = render_theme(&t, &semantic(), 120).unwrap();
    let [x, y, ..] = front.panel;
    // Green opaque behind white 50%, then blue 50%, then red 25%.
    assert_eq!(pixel(&front, x + 45, y - 10), [96, 95, 64, 255]);
    assert_eq!(pixel(&front, x + 45, y + 4), [144, 95, 112, 255]);
    t.assets.insert(
        "assets/1.png".into(),
        RgbaImage::from_pixel(2, 2, Rgba([255, 255, 255, 255])),
    );
    let replaced = render_theme(&t, &semantic(), 120).unwrap();
    assert_eq!(pixel(&replaced, x + 45, y - 10), [192, 191, 128, 255]);
}

#[test]
fn over_budget_falls_back_to_the_whole_undecorated_surface() {
    let mut t = theme();
    let plain = render_theme(&t, &candidates(true), 480).unwrap();
    for (z, anchor, offset) in [(1, "top-left", -350), (-1, "bottom-right", 350)] {
        portrait(
            &mut t,
            z,
            Scene::Grid,
            Placement {
                anchor: anchor.into(),
                dx: offset,
                dy: offset,
                width: 192,
                opacity: 1.,
            },
            [255; 4],
        );
    }
    let large = render_theme(&t, &candidates(true), 480).unwrap();
    assert_eq!(large.panel, plain.panel);
    assert!(large.pixels == plain.pixels);
}

#[test]
fn a_flipped_row_on_a_small_display_keeps_the_active_candidate_visible() {
    let mut t = theme();
    t.doc.base.accent_color = "#ff0044".into();
    for selected in [0, 4, 8] {
        let mut content = candidates(false);
        if let PopupContent::Candidates {
            candidates,
            selected_index,
            ..
        } = &mut content
        {
            candidates.extend_from_within(0..3);
            *selected_index = selected;
        }
        let normal = render_theme(&t, &content, 120).unwrap();
        assert!(normal.bare[2] > 530);
        for limit in [400, 530] {
            let row =
                zeta_capsule::render_theme_with_row_limit(&t, &content, 120, Some(limit)).unwrap();
            assert!(row.bare[2] <= limit);
            assert!(row.pixels.as_chunks::<4>().0.contains(&[68, 0, 255, 255]));
        }
    }
}

#[test]
fn long_labels_stay_inside_the_panel_even_when_the_selection_is_last() {
    let mut t = theme();
    t.doc.base.shadow = false;
    t.doc.base.font_size = 18.;
    t.doc.base.padding_x = 22.;
    t.doc.base.item_gap = 20.;
    t.doc.base.accent_color = "#ff0044".into();
    let long = "长度测试".repeat(20);
    for grid in [false, true] {
        let mut content = candidates(grid);
        if let PopupContent::Candidates {
            candidates,
            selected_index,
            ..
        } = &mut content
        {
            *selected_index = candidates.len() - 1;
            for item in candidates {
                item.text = long.clone();
            }
        }
        for heading in [None, Some(long.clone())] {
            content.set_heading(heading);
            let frame = render_theme(&t, &content, 160).unwrap();
            assert!(frame.width <= 800, "panel was {}px wide", frame.width);
            assert!(frame.pixels.as_chunks::<4>().0.contains(&[68, 0, 255, 255]));
            for y in 0..frame.pixel_height {
                assert_eq!(pixel(&frame, frame.pixel_width - 1, y)[3], 0);
            }
        }
    }
    let content = PopupContent::from_hint(
        &format!("语义建议: {long} → {long} (Alt+Return 采纳)"),
        true,
    );
    assert!(render_theme(&t, &content, 120).unwrap().width <= 800);
}

#[test]
fn v1_preserves_rgba_including_tinted_elements_and_semantic_borders() {
    let mut t = theme();
    let base = &mut t.doc.base;
    base.shadow = false;
    for field in [
        &mut base.background,
        &mut base.border_color,
        &mut base.text_color,
        &mut base.accent_color,
        &mut base.accent_text_color,
        &mut base.muted_color,
        &mut base.keycap_border,
        &mut base.keycap_bg,
        &mut base.semantic_accent_color,
    ] {
        *field = "#ffff0000".into();
    }
    for content in scenes() {
        let frame = render_theme(&t, &content, 120).unwrap();
        assert!(
            frame.pixels.iter().all(|&x| x == 0),
            "ignored alpha for {:?}",
            scene_for(&content)
        );
    }
    t.doc.styles.entry(Scene::Semantic).or_default().extend([
        ("border_color".into(), "#00ff55".into()),
        ("border_width".into(), 4.into()),
    ]);
    let frame = render_theme(&t, &semantic(), 120).unwrap();
    let [x, y, w, _] = frame.panel;
    assert_eq!(pixel(&frame, x + w / 2, y + 2), [85, 255, 0, 255]);
    let bar = render_theme(&t, &candidates(false), 120).unwrap();
    assert!(bar.pixels.iter().all(|&x| x == 0));
}

#[test]
fn resolved_style_drives_heading_shortcuts_and_timers_only_for_its_own_scene() {
    use std::time::Duration;
    let mut t = theme();
    t.doc
        .styles
        .entry(Scene::Grid)
        .or_default()
        .insert("show_shortcut_hints".into(), false.into());
    t.doc
        .styles
        .entry(Scene::Stream)
        .or_default()
        .insert("hint_timeout_ms".into(), 0.into());
    t.doc
        .styles
        .entry(Scene::Semantic)
        .or_default()
        .insert("semantic_hint_timeout_ms".into(), 4567.into());
    let timeout = |c: &PopupContent| hint_timeout(&style_for(&t, c), c);
    let [row, grid, stream, semantic, voice] = scenes();
    assert!(style_for(&t, &row).show_shortcut_hints);
    assert!(!style_for(&t, &grid).show_shortcut_hints);
    assert_eq!(timeout(&stream), None);
    assert_eq!(timeout(&semantic), Some(Duration::from_millis(4567)));
    assert_eq!(timeout(&voice), None);
    assert_eq!(
        timeout(&PopupContent::from_hint("隐私", false)),
        Some(Duration::from_millis(t.doc.base.hint_timeout_ms))
    );
}
