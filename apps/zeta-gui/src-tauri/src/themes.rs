//! Control-center side of local themes. Only the native file chooser supplies
//! an export destination. No client-supplied path is opened.
use std::{collections::BTreeMap, io::Write, path::Path};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use zeta_capsule::{PopupContent, render_theme};
use zeta_frontend::popup::voice::VoiceCapsule;
use zeta_theme::{
    Layout, Scene, Snapshot, ThemeDocument,
    library::{Bundle, Entry, Library, normalize_image},
};
use zeta_types::{Candidate, CandidateLang, CandidateSource, ThemeConfig};

type Reply<T> = Result<T, String>;
const MAX_FILE: usize = 16 * 1024 * 1024;
async fn worker<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| "主题操作未能完成".to_owned())?
        .map_err(|e| format!("{e:#}"))
}

fn library() -> Result<Library> {
    Ok(Library::new(
        ThemeConfig::default_theme_path().context("没有配置目录")?,
    ))
}

fn data_url(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}

fn decode(data: &str) -> Result<Vec<u8>> {
    let (_, payload) = data.split_once(',').context("文件内容不完整")?;
    ensure!(payload.len() <= MAX_FILE.div_ceil(3) * 4, "文件超过 16 MiB");
    let bytes = STANDARD.decode(payload).context("无法解码文件")?;
    ensure!(bytes.len() <= MAX_FILE, "文件超过 16 MiB");
    Ok(bytes)
}

#[derive(Serialize, Deserialize)]
pub(super) struct WebBundle {
    doc: ThemeDocument,
    files: BTreeMap<String, String>,
}

impl From<Bundle> for WebBundle {
    fn from(bundle: Bundle) -> Self {
        Self {
            doc: bundle.doc,
            files: bundle
                .files
                .into_iter()
                .map(|(name, png)| (name, data_url(&png)))
                .collect(),
        }
    }
}

impl WebBundle {
    fn unpack(self) -> Result<Bundle> {
        self.doc.validate()?;
        ensure!(self.files.len() <= 8, "图片超过 8 张");
        let mut total = 0;
        let mut files = BTreeMap::new();
        for (name, data) in self.files {
            let bytes = decode(&data)?;
            total += bytes.len();
            ensure!(total <= 24 * 1024 * 1024, "图片总量超出限制");
            files.insert(name, bytes);
        }
        Ok(Bundle {
            doc: self.doc,
            files,
        })
    }
}

#[derive(Serialize)]
pub(super) struct Catalog {
    entries: Vec<Entry>,
    active: Option<Entry>,
    current: ThemeConfig,
    warning: Option<String>,
}

#[tauri::command]
pub(super) async fn theme_catalog() -> Reply<Catalog> {
    worker(|| {
        let lib = library()?;
        let mut warning = None;
        let active = lib.active().unwrap_or_else(|e| {
            warning = Some(format!("当前主题引用不可用 · {e}"));
            None
        });
        let path = ThemeConfig::default_theme_path().context("没有配置目录")?;
        let current = Snapshot::load_base(&path)
            .map(|s| s.doc.base)
            .unwrap_or_else(|e| {
                warning = Some(format!("当前主题无法读取 · {e}"));
                ThemeConfig::default()
            });
        Ok(Catalog {
            entries: lib.list()?,
            active,
            current,
            warning,
        })
    })
    .await
}

#[tauri::command]
pub(super) async fn theme_open(entry: Entry) -> Reply<WebBundle> {
    worker(move || Ok(library()?.read(&entry.id, &entry.rev)?.into())).await
}

#[tauri::command]
pub(super) async fn theme_save(previous: Option<Entry>, bundle: WebBundle) -> Reply<Entry> {
    worker(move || library()?.save(previous.as_ref(), &bundle.unpack()?)).await
}

#[tauri::command]
pub(super) async fn theme_apply(entry: Entry) -> Reply<()> {
    worker(move || library()?.apply(&entry)).await
}

#[tauri::command]
pub(super) async fn theme_delete(entry: Entry) -> Reply<()> {
    worker(move || library()?.delete(&entry)).await
}

#[tauri::command]
pub(super) async fn theme_import(data: String) -> Reply<WebBundle> {
    worker(move || Ok(Bundle::import(&decode(&data)?)?.into())).await
}

#[tauri::command]
pub(super) async fn theme_image(data: String) -> Reply<String> {
    worker(move || Ok(data_url(&normalize_image(&decode(&data)?)?))).await
}

fn export_at(destination: &Path, bundle: &Bundle, base_only: bool) -> Result<()> {
    let bytes = if base_only {
        bundle.export_base()?
    } else {
        bundle.export()?
    };
    let parent = destination.parent().context("无法确定目标文件夹")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    Bundle::import(&std::fs::read(tmp.path())?).context("导出校验失败")?;
    tmp.persist(destination)?;
    Ok(())
}

#[tauri::command]
pub(super) async fn theme_export(bundle: WebBundle, base_only: bool) -> Reply<bool> {
    worker(move || {
        let bundle = bundle.unpack()?;
        let name: String = bundle
            .doc
            .name
            .chars()
            .take(60)
            .map(|ch| {
                if ch.is_alphanumeric() || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let (label, extension) = if base_only {
            ("基础样式（不含立绘和各场景设置）", "toml")
        } else {
            ("Zeta 主题", "zeta-theme")
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(format!("导出{label}"))
            .set_file_name(format!("{name}.{extension}"))
            .add_filter(label, &[extension])
            .save_file()
        else {
            return Ok(false);
        };
        export_at(&path, &bundle, base_only)?;
        Ok(true)
    })
    .await
}

fn example(scene: Scene, long: bool) -> PopupContent {
    match scene {
        Scene::Bar | Scene::Grid => {
            let grid = scene == Scene::Grid;
            let candidates = [
                "月光", "月亮", "月色", "月台", "月球", "月夜", "月影", "月饼", "月末",
            ]
            .into_iter()
            .take(if grid {
                9
            } else if long {
                7
            } else {
                3
            })
            .map(|s| Candidate {
                text: s.to_owned(),
                raw_input: "yue".into(),
                lang: CandidateLang::Chinese,
                score: 1.0,
                source: CandidateSource::Rime,
                comment: None,
            })
            .collect();
            PopupContent::Candidates {
                composition: None,
                candidates,
                selected_index: 0,
                page_label: Some("1/3".into()),
                show_page_keys: true,
                grid,
            }
        }
        Scene::Stream => {
            PopupContent::from_hint("已替换 → 月光 · Tab 换词(月亮) · Alt+BS 撤销", false)
        }
        Scene::Semantic => {
            PopupContent::from_hint("语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)", true)
        }
        Scene::Voice if long => PopupContent::Voice(VoiceCapsule::Confirm),
        Scene::Voice => PopupContent::Voice(VoiceCapsule::Recording {
            levels: [
                3, 2, 8, 5, 2, 7, 4, 5, 6, 7, 8, 4, 2, 7, 3, 5, 4, 6, 7, 2, 1,
            ],
            seconds: 12,
            remaining: 108,
            local: true,
            preview: String::new(),
        }),
    }
}

#[derive(Serialize)]
pub(super) struct Preview {
    width: i32,
    height: i32,
    panel: [i32; 4],
    src: String,
}

fn preview(snapshot: &Snapshot, scene: Scene, long: bool, scale: f64) -> Result<Preview> {
    let frame = render_theme(
        snapshot,
        &example(scene, long),
        (scale.clamp(1.0, 4.0) * 120.).round() as u32,
    )?;
    let mut rgba = frame.pixels;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        let alpha = u32::from(pixel[3]);
        if (1..255).contains(&alpha) {
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(
        &mut png,
        frame.pixel_width as u32,
        frame.pixel_height as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(Preview {
        width: frame.width,
        height: frame.height,
        panel: frame.panel,
        src: data_url(&png),
    })
}

#[tauri::command]
pub(super) async fn theme_preview(
    theme: ThemeConfig,
    layout: Layout,
    scene: Scene,
    long: bool,
    scale: f64,
) -> Reply<Preview> {
    worker(move || {
        let mut doc = ThemeDocument::legacy(theme);
        doc.layout = layout;
        doc.name = "预览".into();
        doc.validate()?;
        preview(
            &Snapshot {
                doc,
                assets: Default::default(),
            },
            scene,
            long,
            scale,
        )
    })
    .await
}

#[tauri::command]
pub(super) async fn theme_thumbnail(entry: Entry, scale: f64) -> Reply<Preview> {
    worker(move || {
        let snapshot = library()?.snapshot(&entry.id, &entry.rev)?;
        preview(&snapshot, Scene::Bar, false, scale)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_renders_real_examples_and_preserves_panel_geometry() {
        let mut doc = ThemeDocument::legacy(ThemeConfig::default());
        doc.layout = Layout::V1;
        let snapshot = Snapshot {
            doc,
            assets: Default::default(),
        };
        for scene in [
            Scene::Bar,
            Scene::Grid,
            Scene::Stream,
            Scene::Semantic,
            Scene::Voice,
        ] {
            assert_eq!(zeta_capsule::scene_for(&example(scene, false)), Some(scene));
            let sample = preview(&snapshot, scene, false, 1.5).unwrap();
            let [left, top, width, height] = sample.panel;
            assert!(
                width > 0
                    && height > 0
                    && width + left <= sample.width
                    && height + top <= sample.height
            );
            let png = decode(&sample.src).unwrap();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(
                u32::from_be_bytes(png[16..20].try_into().unwrap()),
                (sample.width as f64 * 1.5).ceil() as u32
            );
        }
    }

    #[test]
    fn webview_round_trip_reopens_placements_in_another_library() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("theme.toml");
        let lib = Library::new(file.clone());
        let mut doc = ThemeDocument::legacy(ThemeConfig::default());
        doc.layout = Layout::V1;
        let key = "assets/img.png".to_string();
        let place = |dx, dy| zeta_theme::Placement {
            dx,
            dy,
            width: 97,
            anchor: "top-center".into(),
            ..Default::default()
        };
        doc.portraits.push(zeta_theme::Portrait {
            id: 1,
            asset: key.clone(),
            z: 1,
            visible: true,
            scenes: vec![Scene::Bar, Scene::Semantic],
            placements: BTreeMap::from([
                (Scene::Bar, place(-26, 3)),
                (Scene::Semantic, place(32, 39)),
            ]),
        });
        let image = include_bytes!("../../../../brand/launcher/desktop/dark/zeta-32.png");
        let web = WebBundle {
            doc,
            files: BTreeMap::from([(key, data_url(&normalize_image(image)?))]),
        };
        let entry = lib.save(None, &web.unpack()?)?;
        let reload: WebBundle = lib.read(&entry.id, &entry.rev)?.into();
        let path = temp.path().join("copy.zeta-theme");
        let bundle = reload.unpack()?;
        let legacy_path = temp.path().join("copy.toml");
        export_at(&legacy_path, &bundle, true)?;
        let legacy = Bundle::import(&std::fs::read(legacy_path)?)?;
        assert_eq!(legacy.doc.layout, Layout::Legacy);
        assert_eq!(legacy.doc.base.font_size, bundle.doc.base.font_size);
        assert!(legacy.doc.portraits.is_empty() && legacy.doc.styles.is_empty());
        export_at(&path, &bundle, false)?;
        let imported = Bundle::import(&std::fs::read(path)?)?;
        let duplicate = lib.save(None, &imported)?;
        assert_ne!(duplicate.id, entry.id);
        lib.apply(&duplicate)?;
        let snapshot = Snapshot::load(&file)?;
        let positions = &snapshot.doc.portraits[0].placements;
        assert_eq!(positions[&Scene::Bar], place(-26, 3));
        assert_eq!(positions[&Scene::Semantic], place(32, 39));
        Ok(())
    }
}
