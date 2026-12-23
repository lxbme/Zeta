#[cfg(feature = "config")]
use std::path::{Path, PathBuf};

#[cfg(feature = "config")]
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Parsed RGBA color in `[0.0, 1.0]` floating-point channels for Cairo / Direct2D / AppKit renderers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    /// Parses `#RRGGBB` or `#RRGGBBAA` hex color strings. Falls back to opaque white on malformed input.
    pub fn parse_hex(spec: &str) -> Option<Self> {
        let hex = spec.trim().trim_start_matches('#');
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self {
                    r: r as f64 / 255.0,
                    g: g as f64 / 255.0,
                    b: b as f64 / 255.0,
                    a: 1.0,
                })
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self {
                    r: r as f64 / 255.0,
                    g: g as f64 / 255.0,
                    b: b as f64 / 255.0,
                    a: a as f64 / 255.0,
                })
            }
            _ => None,
        }
    }

    pub fn parse_or(spec: &str, fallback: Self) -> Self {
        Self::parse_hex(spec).unwrap_or(fallback)
    }
}

/// Layout style for the post-replace `Tab` candidate picker in `StreamReplace` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabPickerLayout {
    /// Classic single-row horizontal bar (default).
    #[default]
    Bar,
    /// Compact 3×3 nine-grid (`九宫格`) with floating page indicator dots.
    Grid,
}

/// Configurable visual theme for Zeta's floating 1-line capsule popup.
/// Loaded from `~/.config/zeta/theme.toml` (hot-reloaded automatically) and editable from the Phase 3.2 GUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// Optional preset name (`"catppuccin-mocha"`, `"catppuccin-latte"`, `"tokyo-night"`, `"minimal-light"`).
    pub preset: String,
    /// Primary font family passed to Pango / CoreText / DirectWrite.
    pub font_family: String,
    /// Primary candidate & hint font size in pt.
    pub font_size: f64,
    /// Small badge / index font size in pt.
    pub badge_font_size: f64,
    /// Capsule background color (`#RRGGBB` or `#RRGGBBAA`).
    pub background: String,
    /// Subtle capsule outline border color.
    pub border_color: String,
    /// Border stroke width in logical px.
    pub border_width: f64,
    /// Capsule corner radius in logical px.
    pub border_radius: f64,
    /// Whether to draw the floating drop shadow around the capsule.
    pub shadow: bool,
    /// Whether to show keyboard shortcut keycaps (`Tab`, `Alt ⌫`, `Alt ↵`) in hint capsules.
    pub show_shortcut_hints: bool,
    /// Layout style for the `StreamReplace` post-replace `Tab` candidate picker (`"bar"` or `"grid"`).
    pub tab_picker_layout: TabPickerLayout,
    /// Horizontal inner padding in logical px.
    pub padding_x: f64,
    /// Vertical inner padding in logical px.
    pub padding_y: f64,
    /// Horizontal gap between candidate items in logical px.
    pub item_gap: f64,
    /// Primary text color.
    pub text_color: String,
    /// Secondary/muted text color (candidate numbers, shortcut hints, comments).
    pub muted_color: String,
    /// Highlight pill background for selected candidate & stream mode badge.
    pub accent_color: String,
    /// Foreground text color inside the selected accent pill.
    pub accent_text_color: String,
    /// Highlight color for async semantic suggestion capsules (`语义建议`).
    pub semantic_accent_color: String,
    /// Highlight color for privacy / password bypass indicator.
    pub privacy_accent_color: String,
    /// Fill color for keyboard shortcut keycaps (`Tab`, `Alt ↵`, `Alt ⌫`, `-`, `=`).
    pub keycap_bg: String,
    /// Border color for keyboard shortcut keycaps.
    pub keycap_border: String,
    /// Auto-hide duration (ms) for post-replace stream hints (`0` = keep until next key).
    pub hint_timeout_ms: u64,
    /// Auto-hide duration (ms) for semantic suggestion capsules.
    pub semantic_hint_timeout_ms: u64,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self::preset("macos-light")
    }
}

impl ThemeConfig {
    pub fn preset(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "macos-light" | "macos" => Self {
                preset: "macos-light".into(),
                font_family: "PingFang SC, SF Pro Text, Noto Sans CJK SC, Sans".into(),
                font_size: 14.0,
                badge_font_size: 11.0,
                background: "#fffffffa".into(),
                border_color: "#d4d4d8cc".into(),
                border_width: 0.85,
                border_radius: 11.0,
                shadow: true,
                show_shortcut_hints: true,
                tab_picker_layout: TabPickerLayout::Bar,
                padding_x: 4.0,
                padding_y: 4.0,
                item_gap: 6.0,
                text_color: "#3a3a3c".into(),
                muted_color: "#8e8e93".into(),
                accent_color: "#5085fb".into(),
                accent_text_color: "#ffffff".into(),
                semantic_accent_color: "#28cd41".into(),
                privacy_accent_color: "#ff3b30".into(),
                keycap_bg: "#0000000a".into(),
                keycap_border: "#0000001a".into(),
                hint_timeout_ms: 3200,
                semantic_hint_timeout_ms: 6500,
            },
            "macos-dark" => Self {
                preset: "macos-dark".into(),
                font_family: "PingFang SC, SF Pro Text, Noto Sans CJK SC, Sans".into(),
                font_size: 14.0,
                badge_font_size: 11.0,
                background: "#262629f2".into(),
                border_color: "#ffffff22".into(),
                border_width: 0.85,
                border_radius: 11.0,
                shadow: true,
                show_shortcut_hints: true,
                tab_picker_layout: TabPickerLayout::Bar,
                padding_x: 4.0,
                padding_y: 4.0,
                item_gap: 6.0,
                text_color: "#f2f2f7".into(),
                muted_color: "#8e8e93".into(),
                accent_color: "#5085fb".into(),
                accent_text_color: "#ffffff".into(),
                semantic_accent_color: "#30d158".into(),
                privacy_accent_color: "#ff453a".into(),
                keycap_bg: "#ffffff14".into(),
                keycap_border: "#ffffff24".into(),
                hint_timeout_ms: 3200,
                semantic_hint_timeout_ms: 6500,
            },
            "catppuccin-latte" | "minimal-light" | "light" => Self {
                preset: "catppuccin-latte".into(),
                font_family: "Noto Sans CJK SC, Sans".into(),
                font_size: 13.0,
                badge_font_size: 10.5,
                background: "#eff1f5f2".into(),
                border_color: "#bcc0ccdd".into(),
                border_width: 1.0,
                border_radius: 10.0,
                shadow: true,
                show_shortcut_hints: true,
                tab_picker_layout: TabPickerLayout::Bar,
                padding_x: 12.0,
                padding_y: 6.5,
                item_gap: 10.0,
                text_color: "#4c4f69".into(),
                muted_color: "#7c7f93".into(),
                accent_color: "#1e66f5".into(),
                accent_text_color: "#ffffff".into(),
                semantic_accent_color: "#40a02b".into(),
                privacy_accent_color: "#d20f39".into(),
                keycap_bg: "#dce0e8e6".into(),
                keycap_border: "#9ca0b099".into(),
                hint_timeout_ms: 3200,
                semantic_hint_timeout_ms: 6500,
            },
            "tokyo-night" => Self {
                preset: "tokyo-night".into(),
                font_family: "Noto Sans CJK SC, Sans".into(),
                font_size: 13.0,
                badge_font_size: 10.5,
                background: "#1a1b26f0".into(),
                border_color: "#414868cc".into(),
                border_width: 1.0,
                border_radius: 10.0,
                shadow: true,
                show_shortcut_hints: true,
                tab_picker_layout: TabPickerLayout::Bar,
                padding_x: 12.0,
                padding_y: 6.5,
                item_gap: 10.0,
                text_color: "#c0caf5".into(),
                muted_color: "#7aa2f7b0".into(),
                accent_color: "#7aa2f7".into(),
                accent_text_color: "#15161e".into(),
                semantic_accent_color: "#9ece6a".into(),
                privacy_accent_color: "#f7768e".into(),
                keycap_bg: "#292e42e6".into(),
                keycap_border: "#565f89aa".into(),
                hint_timeout_ms: 3200,
                semantic_hint_timeout_ms: 6500,
            },
            _ => Self {
                preset: "catppuccin-mocha".into(),
                font_family: "Noto Sans CJK SC, Sans".into(),
                font_size: 13.0,
                badge_font_size: 10.5,
                background: "#1e1e2ef0".into(),
                border_color: "#45475acc".into(),
                border_width: 1.0,
                border_radius: 10.0,
                shadow: true,
                show_shortcut_hints: true,
                tab_picker_layout: TabPickerLayout::Bar,
                padding_x: 12.0,
                padding_y: 6.5,
                item_gap: 10.0,
                text_color: "#cdd6f4".into(),
                muted_color: "#9399b2".into(),
                accent_color: "#89b4fa".into(),
                accent_text_color: "#11111b".into(),
                semantic_accent_color: "#a6e3a1".into(),
                privacy_accent_color: "#f38ba8".into(),
                keycap_bg: "#313244e8".into(),
                keycap_border: "#585b70cc".into(),
                hint_timeout_ms: 3200,
                semantic_hint_timeout_ms: 6500,
            },
        }
    }

    #[cfg(feature = "config")]
    pub fn default_theme_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("zeta/theme.toml"))
    }

    /// Loads a theme TOML file, starting from its `preset` base if specified and overriding
    /// only the fields explicitly present in the file!
    #[cfg(feature = "config")]
    pub fn load_or_default(path: Option<&Path>) -> Result<Self> {
        let candidate = match path {
            Some(p) => Some(p.to_path_buf()),
            None => Self::default_theme_path(),
        };
        if let Some(p) = candidate {
            if p.exists() {
                let raw = std::fs::read_to_string(&p)
                    .with_context(|| format!("reading theme {}", p.display()))?;
                return Self::from_toml_str(&raw)
                    .with_context(|| format!("parsing theme {}", p.display()));
            }
        }
        Ok(Self::default())
    }

    #[cfg(feature = "config")]
    pub fn from_toml_str(raw: &str) -> Result<Self> {
        let table: toml::Table = toml::from_str(raw)?;
        let preset_name = table
            .get("preset")
            .and_then(|v| v.as_str())
            .unwrap_or("macos-light");
        let base = Self::preset(preset_name);
        let mut merged = toml::Value::try_from(&base)?;
        if let (toml::Value::Table(base_map), toml::Value::Table(override_map)) =
            (&mut merged, toml::Value::Table(table))
        {
            for (k, v) in override_map {
                base_map.insert(k, v);
            }
        }
        let theme: Self = merged.try_into()?;
        Ok(theme)
    }

    #[cfg(feature = "config")]
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn bg_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.background,
            Rgba {
                r: 0.12,
                g: 0.12,
                b: 0.18,
                a: 0.94,
            },
        )
    }
    pub fn border_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.border_color,
            Rgba {
                r: 0.27,
                g: 0.28,
                b: 0.35,
                a: 0.8,
            },
        )
    }
    pub fn text_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.text_color,
            Rgba {
                r: 0.80,
                g: 0.84,
                b: 0.96,
                a: 1.0,
            },
        )
    }
    pub fn muted_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.muted_color,
            Rgba {
                r: 0.58,
                g: 0.60,
                b: 0.70,
                a: 1.0,
            },
        )
    }
    pub fn accent_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.accent_color,
            Rgba {
                r: 0.54,
                g: 0.71,
                b: 0.98,
                a: 1.0,
            },
        )
    }
    pub fn accent_text_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.accent_text_color,
            Rgba {
                r: 0.07,
                g: 0.07,
                b: 0.11,
                a: 1.0,
            },
        )
    }
    pub fn semantic_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.semantic_accent_color,
            Rgba {
                r: 0.65,
                g: 0.89,
                b: 0.63,
                a: 1.0,
            },
        )
    }
    pub fn privacy_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.privacy_accent_color,
            Rgba {
                r: 0.95,
                g: 0.55,
                b: 0.66,
                a: 1.0,
            },
        )
    }
    pub fn keycap_bg_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.keycap_bg,
            Rgba {
                r: 0.19,
                g: 0.20,
                b: 0.27,
                a: 0.91,
            },
        )
    }
    pub fn keycap_border_rgba(&self) -> Rgba {
        Rgba::parse_or(
            &self.keycap_border,
            Rgba {
                r: 0.35,
                g: 0.36,
                b: 0.44,
                a: 0.80,
            },
        )
    }
}

#[cfg(feature = "config")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors_and_preset_overrides() {
        let c = Rgba::parse_hex("#89b4fa").unwrap();
        assert!((c.a - 1.0).abs() < 1e-6);
        let c2 = Rgba::parse_hex("#1e1e2e80").unwrap();
        assert!((c2.a - 128.0 / 255.0).abs() < 1e-3);

        let custom = ThemeConfig::from_toml_str(
            r##"
preset = "tokyo-night"
font_size = 15.0
accent_color = "#ff9e64"
"##,
        )
        .unwrap();
        assert_eq!(custom.preset, "tokyo-night");
        assert_eq!(custom.font_size, 15.0);
        assert_eq!(custom.accent_color, "#ff9e64");
        // Preserves tokyo-night base background!
        assert_eq!(custom.background, "#1a1b26f0");
        assert!(custom.shadow);

        let flat = ThemeConfig::from_toml_str(
            r##"
preset = "tokyo-night"
border_radius = 4.0
shadow = false
show_shortcut_hints = false
tab_picker_layout = "grid"
"##,
        )
        .unwrap();
        assert_eq!(flat.border_radius, 4.0);
        assert!(!flat.shadow);
        assert!(!flat.show_shortcut_hints);
        assert_eq!(flat.tab_picker_layout, TabPickerLayout::Grid);
        assert!(custom.show_shortcut_hints);
        assert_eq!(custom.tab_picker_layout, TabPickerLayout::Bar);
    }
}
