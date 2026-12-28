//! Versioned local popup themes shared by the editor and native renderers.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use image::RgbaImage;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::{Map, Value};
use zeta_types::ThemeConfig;

mod images;
pub mod live;
mod snapshot;
pub use snapshot::Snapshot;

#[cfg(feature = "library")]
pub mod library;
#[cfg(feature = "library")]
mod package;

const MAX_LAYERS: usize = 8;
const MAX_MANIFEST: usize = 128 * 1024;
const MAX_EXPANDED: usize = 24 * 1024 * 1024;
#[cfg(feature = "library")]
const MAX_PACKAGE: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scene {
    Bar,
    Grid,
    Stream,
    Semantic,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Legacy,
    V1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub anchor: String,
    pub dx: i32,
    pub dy: i32,
    pub width: u32,
    pub opacity: f64,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            anchor: "top-right".into(),
            dx: 0,
            dy: 0,
            width: 96,
            opacity: 1.0,
        }
    }
}

impl Placement {
    fn validate(&self) -> Result<()> {
        ensure!(
            matches!(
                self.anchor.as_str(),
                "top-left"
                    | "top-center"
                    | "top-right"
                    | "bottom-left"
                    | "bottom-center"
                    | "bottom-right"
            ),
            "无效的立绘锚点 {}",
            self.anchor
        );
        ensure!(
            (-350..=350).contains(&self.dx) && (-350..=350).contains(&self.dy),
            "立绘偏移须在 ±350 以内"
        );
        ensure!((24..=192).contains(&self.width), "立绘宽度须为 24–192");
        ensure!((0.0..=1.0).contains(&self.opacity), "立绘不透明度须为 0–1");
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portrait {
    pub id: u32,
    pub asset: String,
    pub visible: bool,
    pub z: i32,
    pub scenes: Vec<Scene>,
    pub placements: BTreeMap<Scene, Placement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeDocument {
    pub version: u32,
    pub name: String,
    pub layout: Layout,
    #[serde(deserialize_with = "deserialize_base")]
    pub base: ThemeConfig,
    pub styles: BTreeMap<Scene, Map<String, Value>>,
    pub portraits: Vec<Portrait>,
}

// ThemeConfig accepts partial legacy TOML. A portable manifest must stand on
// its own even when the defaults on the destination machine have changed.
fn deserialize_base<'de, D: Deserializer<'de>>(de: D) -> Result<ThemeConfig, D::Error> {
    let fields = Map::deserialize(de)?;
    let known = base_fields().map_err(de::Error::custom)?;
    for (key, value) in &fields {
        let expected = known
            .get(key)
            .ok_or_else(|| de::Error::custom(format!("未知基础样式字段 {key}")))?;
        check_field_type(key, expected, value).map_err(de::Error::custom)?;
    }
    for key in known.keys() {
        if !fields.contains_key(key) {
            return Err(de::Error::custom(format!("缺少基础样式字段 {key}")));
        }
    }
    serde_json::from_value(Value::Object(fields)).map_err(de::Error::custom)
}

fn base_fields() -> Result<Map<String, Value>> {
    let Value::Object(fields) = serde_json::to_value(ThemeConfig::default())? else {
        anyhow::bail!("无效的基础样式");
    };
    Ok(fields)
}

// Identify a malformed field before serde reports a type error without its
// key. Integer JSON numbers are also valid for floating-point style values.
fn check_field_type(key: &str, expected: &Value, value: &Value) -> Result<()> {
    let valid = match expected {
        Value::Number(n) if n.is_u64() => value.is_u64(),
        Value::Number(_) => value.is_number(),
        Value::Bool(_) => value.is_boolean(),
        Value::String(_) => value.is_string(),
        _ => false,
    };
    ensure!(valid, "{key} 的数据类型无效");
    Ok(())
}

impl ThemeDocument {
    pub fn legacy(base: ThemeConfig) -> Self {
        Self {
            version: 1,
            name: if base.preset.trim().is_empty() {
                "旧版主题".into()
            } else {
                base.preset.clone()
            },
            layout: Layout::Legacy,
            base,
            styles: BTreeMap::new(),
            portraits: Vec::new(),
        }
    }

    pub fn resolve(&self, scene: Scene) -> ThemeConfig {
        self.try_resolve(scene)
            .unwrap_or_else(|_| self.base.clone())
    }

    fn try_resolve(&self, scene: Scene) -> Result<ThemeConfig> {
        let Some(style) = self.styles.get(&scene) else {
            return Ok(self.base.clone());
        };
        let mut base = serde_json::to_value(&self.base)?;
        for (key, value) in style {
            ensure!(
                key != "tab_picker_layout",
                "tab_picker_layout 仅能在基础样式设置"
            );
            let target = base
                .get_mut(key)
                .with_context(|| format!("未知样式字段 {key}"))?;
            check_field_type(key, target, value)?;
            *target = value.clone();
        }
        Ok(serde_json::from_value(base)?)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "不支持的主题版本 {}", self.version);
        ensure!(
            !self.name.trim().is_empty() && !self.name.contains(char::is_control),
            "无效的主题名称"
        );
        validate_config(&self.base)?;
        for &scene in self.styles.keys() {
            self.try_resolve(scene)
                .and_then(|config| validate_config(&config))
                .with_context(|| format!("{scene:?} 样式无效"))?;
        }

        ensure!(self.portraits.len() <= MAX_LAYERS, "每个主题最多 8 层立绘");
        let mut ids = BTreeSet::new();
        let mut order = BTreeSet::new();
        let mut paths = BTreeMap::new();
        for layer in &self.portraits {
            ensure!(ids.insert(layer.id), "立绘 ID 重复 {}", layer.id);
            ensure!(
                layer.z != 0 && order.insert(layer.z),
                "无效的立绘层级 {}",
                layer.z
            );
            validate_asset_path(&layer.asset)?;
            if let Some(previous) = paths.insert(layer.asset.to_ascii_lowercase(), &layer.asset) {
                ensure!(previous == &layer.asset, "图片名大小写冲突 {}", layer.asset);
            }
            let mut seen = BTreeSet::new();
            for scene in &layer.scenes {
                ensure!(
                    seen.insert(scene) && layer.placements.contains_key(scene),
                    "立绘 {} 的场景 {scene:?} 重复或未设置位置",
                    layer.id
                );
            }
            // Unchecked scenes retain their independent transform for reselection.
            for (scene, placement) in &layer.placements {
                placement
                    .validate()
                    .with_context(|| format!("立绘 {} 的场景 {scene:?}", layer.id))?;
            }
        }
        Ok(())
    }

    fn asset_paths(&self) -> BTreeSet<&str> {
        self.portraits.iter().map(|p| p.asset.as_str()).collect()
    }
}

fn validate_config(theme: &ThemeConfig) -> Result<()> {
    for (field, size) in [
        ("font_size", theme.font_size),
        ("badge_font_size", theme.badge_font_size),
    ] {
        ensure!(size > 0.0 && size <= 64.0, "{field} 须大于 0 且不超过 64");
    }
    for (field, size) in [
        ("padding_x", theme.padding_x),
        ("padding_y", theme.padding_y),
        ("item_gap", theme.item_gap),
        ("border_radius", theme.border_radius),
    ] {
        ensure!((0.0..=128.0).contains(&size), "{field} 须为 0–128");
    }
    ensure!(
        (0.0..=16.0).contains(&theme.border_width),
        "border_width 须为 0–16"
    );
    ensure!(
        theme.hint_timeout_ms <= 86_400_000,
        "hint_timeout_ms 不可超过 24 小时"
    );
    ensure!(
        theme.semantic_hint_timeout_ms <= 86_400_000,
        "semantic_hint_timeout_ms 不可超过 24 小时"
    );
    ensure!(
        !theme.font_family.contains(char::is_control),
        "font_family 包含非法字符"
    );
    for (field, color) in [
        ("background", &theme.background),
        ("border_color", &theme.border_color),
        ("text_color", &theme.text_color),
        ("muted_color", &theme.muted_color),
        ("accent_color", &theme.accent_color),
        ("accent_text_color", &theme.accent_text_color),
        ("semantic_accent_color", &theme.semantic_accent_color),
        ("privacy_accent_color", &theme.privacy_accent_color),
        ("keycap_bg", &theme.keycap_bg),
        ("keycap_border", &theme.keycap_border),
    ] {
        let color = color.trim();
        let hex = color.strip_prefix('#').unwrap_or(color);
        ensure!(
            matches!(hex.len(), 6 | 8) && hex.bytes().all(|c| c.is_ascii_hexdigit()),
            "{field} 须为 #RRGGBB 或 #RRGGBBAA"
        );
    }
    Ok(())
}

// Also exclude DOS device names. Portable packages may be opened on Windows
// even when the editor that created them runs on Linux.
fn validate_asset_path(path: &str) -> Result<()> {
    let stem = path
        .strip_prefix("assets/")
        .and_then(|name| name.strip_suffix(".png"))
        .with_context(|| format!("无效的图片路径 {path}"))?;
    let upper = stem.to_ascii_uppercase();
    ensure!(
        (1..=128).contains(&stem.len())
            && stem
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            && !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !matches!(
                upper.as_bytes(),
                [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
            ),
        "无效的图片路径 {path}"
    );
    Ok(())
}

pub type Assets = BTreeMap<String, RgbaImage>;
