use std::f64::consts::PI;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use cairo::{
    Antialias, Context, FontOptions, Format, HintMetrics, HintStyle, ImageSurface, LinearGradient,
    LineCap, LineJoin,
};
use pango::FontDescription;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_shm::{Format as ShmFormat, WlShm};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_v2::ZwpInputMethodV2;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2;
use zeta_core::{Candidate, Rgba, ThemeConfig};

/// Default scale numerator (over 120) before compositor reports `wp_fractional_scale_v1`.
const DEFAULT_SCALE_120: u32 = 160; // 1.333x fallback, immediately replaced by PreferredScale

// macOS Sonoma / Sequoia IME unified optical geometry constants (logical px)
const SHADOW_PAD_X: f64 = 8.0;
const SHADOW_PAD_TOP: f64 = 5.0;
const SHADOW_PAD_BOTTOM: f64 = 11.0;
const ICON_BOX: f64 = 20.0;
const KEYCAP_H: f64 = 20.0;
const ARROW_W: f64 = 14.0;
const CHEVRON_W: f64 = 12.0;
const DIVIDER_W: f64 = 1.0;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Normal,
    Semantic,
    Privacy,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeIcon {
    Stream,
    Semantic,
    Check,
    Candidates,
    Privacy,
}

#[derive(Debug, Clone)]
pub enum CapsuleSegment {
    Text {
        text: String,
        muted: bool,
        bold: bool,
        strike: bool,
        accent: Option<AccentKind>,
    },
    /// Crisp custom Cairo vector arrow (never renders raw `->` or `→` font glyphs).
    Arrow {
        accent: AccentKind,
    },
    /// Uniform macOS-style mini keyboard keycap chip (`Tab`, `Alt ↵`, `Alt ⌫`).
    Keycap(String),
    /// Delicate vertical hairline divider.
    Divider,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum PopupContent {
    Hidden,
    Segments {
        icon: BadgeIcon,
        accent: AccentKind,
        segments: Vec<CapsuleSegment>,
    },
    Candidates {
        preedit: String,
        candidates: Vec<Candidate>,
        selected_index: usize,
        page_label: Option<String>,
        show_page_keys: bool,
    },
}

impl PopupContent {
    /// Parses engine/daemon hint strings into structured, label-free visual segments
    /// (SF-style vector icon + crisp vector arrow + uniform keycap chips).
    pub fn from_hint(raw: &str, is_semantic_suggestion: bool) -> Self {
        let trimmed = raw.trim();

        // 1. Semantic suggestion: "语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)"
        if let Some(rest) = trimmed
            .strip_prefix("语义建议:")
            .or_else(|| trimmed.strip_prefix("语义建议："))
        {
            let (pair_part, shortcut_raw) = split_trailing_parens(rest.trim());
            let mut segments = Vec::new();
            if let Some((old_w, new_w)) = split_arrow_pair(pair_part) {
                segments.push(CapsuleSegment::Text {
                    text: old_w.to_string(),
                    muted: true,
                    bold: false,
                    strike: true,
                    accent: None,
                });
                segments.push(CapsuleSegment::Arrow {
                    accent: AccentKind::Semantic,
                });
                segments.push(CapsuleSegment::Text {
                    text: new_w.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: Some(AccentKind::Semantic),
                });
            } else {
                segments.push(CapsuleSegment::Text {
                    text: pair_part.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            }
            let key_label = format_keycap_label(shortcut_raw.unwrap_or("Alt+Return"));
            segments.push(CapsuleSegment::Divider);
            segments.push(CapsuleSegment::Keycap(key_label));
            return Self::Segments {
                icon: BadgeIcon::Semantic,
                accent: AccentKind::Semantic,
                segments,
            };
        }

        // 2. Semantic accepted: "已修正: 无赶方案 → 无感方案 (Alt+BS撤回)"
        if let Some(rest) = trimmed
            .strip_prefix("已修正:")
            .or_else(|| trimmed.strip_prefix("已修正："))
        {
            let (pair_part, _) = split_trailing_parens(rest.trim());
            let mut segments = Vec::new();
            if let Some((old_w, new_w)) = split_arrow_pair(pair_part) {
                segments.push(CapsuleSegment::Text {
                    text: old_w.to_string(),
                    muted: true,
                    bold: false,
                    strike: true,
                    accent: None,
                });
                segments.push(CapsuleSegment::Arrow {
                    accent: AccentKind::Semantic,
                });
                segments.push(CapsuleSegment::Text {
                    text: new_w.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            } else {
                segments.push(CapsuleSegment::Text {
                    text: pair_part.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            }
            segments.push(CapsuleSegment::Divider);
            segments.push(CapsuleSegment::Keycap("Alt ⌫".into()));
            return Self::Segments {
                icon: BadgeIcon::Check,
                accent: AccentKind::Semantic,
                segments,
            };
        }

        // 3. Semantic undo / privacy bypass
        if let Some(rest) = trimmed
            .strip_prefix("已撤回:")
            .or_else(|| trimmed.strip_prefix("已撤回："))
        {
            return Self::Segments {
                icon: BadgeIcon::Check,
                accent: AccentKind::Normal,
                segments: vec![CapsuleSegment::Text {
                    text: rest.trim().to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }],
            };
        }
        if trimmed.contains("隐私") || trimmed.contains("密码") {
            return Self::Segments {
                icon: BadgeIcon::Privacy,
                accent: AccentKind::Privacy,
                segments: vec![CapsuleSegment::Text {
                    text: trimmed.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: Some(AccentKind::Privacy),
                }],
            };
        }

        // 4. Stream post-replace hint: "已替换 → 严重 · Tab 换词(严肃) · Alt+BS 撤销"
        let body = trimmed
            .strip_prefix("已替换 → ")
            .or_else(|| trimmed.strip_prefix("已替换 -> "))
            .unwrap_or(trimmed);

        let parts: Vec<&str> = body.split(" · ").map(str::trim).collect();
        let mut segments = Vec::new();
        if let Some(first) = parts.first().filter(|s| !s.is_empty()) {
            segments.push(CapsuleSegment::Text {
                text: (*first).to_string(),
                muted: false,
                bold: true,
                strike: false,
                accent: None,
            });
        }

        let mut alt_cand: Option<String> = None;
        let mut has_tab = false;
        let mut has_undo = false;
        for part in parts.iter().skip(1) {
            if part.contains("Tab") {
                has_tab = true;
                if let Some(start) = part.find('(') {
                    if let Some(end) = part.rfind(')') {
                        if end > start + 1 {
                            alt_cand = Some(part[start + 1..end].trim().to_string());
                        }
                    }
                }
            } else if part.contains("Alt+BS") || part.contains("撤销") {
                has_undo = true;
            }
        }

        if has_tab || has_undo {
            segments.push(CapsuleSegment::Divider);
            if has_tab {
                segments.push(CapsuleSegment::Keycap("Tab".into()));
            }
            if let Some(next_word) = alt_cand {
                segments.push(CapsuleSegment::Text {
                    text: next_word,
                    muted: true,
                    bold: false,
                    strike: false,
                    accent: None,
                });
            }
            if has_undo {
                segments.push(CapsuleSegment::Keycap("Alt ⌫".into()));
            }
        }

        Self::Segments {
            icon: if is_semantic_suggestion {
                BadgeIcon::Semantic
            } else {
                BadgeIcon::Stream
            },
            accent: if is_semantic_suggestion {
                AccentKind::Semantic
            } else {
                AccentKind::Normal
            },
            segments,
        }
    }
}

fn split_trailing_parens(s: &str) -> (&str, Option<&str>) {
    if let Some(open) = s.rfind('(') {
        if s.ends_with(')') && open < s.len() - 1 {
            let main = s[..open].trim();
            let inner = s[open + 1..s.len() - 1].trim();
            return (main, Some(inner));
        }
    }
    (s.trim(), None)
}

fn split_arrow_pair(s: &str) -> Option<(&str, &str)> {
    s.split_once('→')
        .or_else(|| s.split_once("->"))
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
}

fn format_keycap_label(raw: &str) -> String {
    let token = raw.split_whitespace().next().unwrap_or(raw);
    token
        .replace("Alt+Return", "Alt ↵")
        .replace("Alt+Enter", "Alt ↵")
        .replace("Alt+Backspace", "Alt ⌫")
        .replace("Alt+BS", "Alt ⌫")
        .replace('+', " ")
}

/// Manages the native Wayland `zwp_input_popup_surface_v2` and renders Zeta's
/// macOS Sonoma/Sequoia-inspired translucent IME panel with 1:1 fractional-scale Cairo + Pango.
pub struct PopupRenderer {
    theme_path: Option<PathBuf>,
    last_theme_mtime: Option<SystemTime>,
    pub theme: ThemeConfig,
    surface: Option<WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    buffer: Option<WlBuffer>,
    pub scale_120: u32,
    pub last_content: Option<PopupContent>,
    pub hide_deadline: Option<Instant>,
    visible: bool,
}

impl PopupRenderer {
    pub fn new(theme_path: Option<PathBuf>) -> Self {
        let resolved = theme_path.or_else(ThemeConfig::default_theme_path);
        let mtime = resolved
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        let theme = ThemeConfig::load_or_default(resolved.as_deref()).unwrap_or_default();
        Self {
            theme_path: resolved,
            last_theme_mtime: mtime,
            theme,
            surface: None,
            popup: None,
            viewport: None,
            fractional_scale: None,
            buffer: None,
            scale_120: DEFAULT_SCALE_120,
            last_content: None,
            hide_deadline: None,
            visible: false,
        }
    }

    /// Hot-reloads `theme.toml` if its modification time changed.
    pub fn maybe_reload_theme(&mut self) -> bool {
        let cur_mtime = self
            .theme_path
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        if cur_mtime != self.last_theme_mtime {
            self.last_theme_mtime = cur_mtime;
            match ThemeConfig::load_or_default(self.theme_path.as_deref()) {
                Ok(t) => {
                    tracing::info!(preset = %t.preset, font = %t.font_family, "hot-reloaded popup theme");
                    self.theme = t;
                    return true;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "ignoring malformed theme.toml");
                }
            }
        }
        false
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn hide(&mut self) {
        self.hide_deadline = None;
        self.last_content = None;
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        if let Some(p) = self.popup.take() {
            p.destroy();
        }
        if let Some(s) = self.surface.take() {
            s.destroy();
        }
        if let Some(b) = self.buffer.take() {
            b.destroy();
        }
        self.visible = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show<D>(
        &mut self,
        content: &PopupContent,
        compositor: &WlCompositor,
        shm: &WlShm,
        im: &ZwpInputMethodV2,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<D>,
    ) where
        D: wayland_client::Dispatch<WlSurface, ()>
            + wayland_client::Dispatch<ZwpInputPopupSurfaceV2, ()>
            + wayland_client::Dispatch<WpViewport, ()>
            + wayland_client::Dispatch<WpFractionalScaleV1, ()>
            + wayland_client::Dispatch<wayland_client::protocol::wl_shm_pool::WlShmPool, ()>
            + wayland_client::Dispatch<WlBuffer, ()>
            + 'static,
    {
        match content {
            PopupContent::Hidden => {
                self.hide();
                return;
            }
            PopupContent::Segments { accent, .. } => {
                let timeout_ms = match accent {
                    AccentKind::Semantic => self.theme.semantic_hint_timeout_ms,
                    AccentKind::Normal | AccentKind::Privacy => self.theme.hint_timeout_ms,
                };
                self.hide_deadline = if timeout_ms > 0 {
                    Some(Instant::now() + Duration::from_millis(timeout_ms))
                } else {
                    None
                };
            }
            PopupContent::Candidates { .. } => {
                self.hide_deadline = None;
            }
        }

        if self.surface.is_none() || self.popup.is_none() {
            let surf = compositor.create_surface(qh, ());
            let pop = im.get_input_popup_surface(&surf, qh, ());
            if let Some(vp_mgr) = viewporter {
                self.viewport = Some(vp_mgr.get_viewport(&surf, qh, ()));
            }
            if let Some(fs_mgr) = fractional_scale_mgr {
                self.fractional_scale = Some(fs_mgr.get_fractional_scale(&surf, qh, ()));
            }
            self.surface = Some(surf);
            self.popup = Some(pop);
        }

        let use_viewport = self.viewport.is_some();
        let effective_scale_120 = if use_viewport {
            self.scale_120.max(120)
        } else {
            ((self.scale_120 + 60) / 120).max(1) * 120
        };

        let Ok((width_logical, height_logical, width_px, height_px, rgba_bytes)) =
            render_capsule_argb(&self.theme, content, effective_scale_120)
        else {
            return;
        };

        let stride = width_px * 4;

        let Ok(fd) = create_shm_fd(&rgba_bytes) else {
            return;
        };
        let pool = shm.create_pool(fd.as_fd(), rgba_bytes.len() as i32, qh, ());
        let new_buf =
            pool.create_buffer(0, width_px, height_px, stride, ShmFormat::Argb8888, qh, ());
        pool.destroy();

        if let Some(ref surf) = self.surface {
            if let Some(ref vp) = self.viewport {
                surf.set_buffer_scale(1);
                vp.set_destination(width_logical, height_logical);
            } else {
                let int_scale = (effective_scale_120 / 120).max(1) as i32;
                surf.set_buffer_scale(int_scale);
            }
            surf.attach(Some(&new_buf), 0, 0);
            surf.damage_buffer(0, 0, width_px, height_px);
            surf.commit();
        }
        if let Some(old) = self.buffer.replace(new_buf) {
            old.destroy();
        }
        self.last_content = Some(content.clone());
        self.visible = true;
    }
}

fn create_shm_fd(bytes: &[u8]) -> Result<OwnedFd> {
    let name = CString::new("zeta-wayland-popup")?;
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        anyhow::bail!("memfd_create failed: {}", std::io::Error::last_os_error());
    }
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    file.flush()?;
    Ok(file.into())
}

fn draw_rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let radius = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, y + h - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 1.5 * PI);
    cr.close_path();
}

fn set_rgba(cr: &Context, c: Rgba) {
    cr.set_source_rgba(c.r, c.g, c.b, c.a);
}

fn with_alpha(c: Rgba, alpha: f64) -> Rgba {
    Rgba { a: alpha, ..c }
}

fn is_light_bg(c: Rgba) -> bool {
    (0.299 * c.r + 0.587 * c.g + 0.114 * c.b) > 0.55
}

fn accent_rgba(theme: &ThemeConfig, accent: AccentKind) -> Rgba {
    match accent {
        AccentKind::Normal => theme.accent_rgba(),
        AccentKind::Semantic => theme.semantic_rgba(),
        AccentKind::Privacy => theme.privacy_rgba(),
    }
}

fn make_layout(
    cr: &Context,
    font_family: &str,
    pt_size: f64,
    weight: pango::Weight,
    text: &str,
) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = FontDescription::from_string(font_family);
    desc.set_size((pt_size * pango::SCALE as f64).round() as i32);
    desc.set_weight(weight);
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    layout
}

/// Draws a Pango layout aligned cleanly to a shared mathematical baseline `baseline_y`.
fn draw_text_on_baseline(cr: &Context, lay: &pango::Layout, x: f64, baseline_y: f64) {
    let lay_baseline = lay.baseline() as f64 / pango::SCALE as f64;
    cr.move_to(x, baseline_y - lay_baseline);
    pangocairo::functions::show_layout(cr, lay);
}

/// Draws an SF-Symbol-inspired crisp vector icon inside a uniform `20x20` optical squircle slot.
fn draw_icon_badge(cr: &Context, x: f64, center_y: f64, icon: BadgeIcon, color: Rgba, light: bool) {
    let top = center_y - ICON_BOX / 2.0;
    draw_rounded_rect(cr, x, top, ICON_BOX, ICON_BOX, 5.5);
    set_rgba(cr, with_alpha(color, if light { 0.14 } else { 0.18 }));
    cr.fill_preserve().ok();
    set_rgba(cr, with_alpha(color, if light { 0.28 } else { 0.34 }));
    cr.set_line_width(0.75);
    cr.stroke().ok();

    let cx = x + ICON_BOX / 2.0;
    let cy = center_y;
    set_rgba(cr, color);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    match icon {
        BadgeIcon::Candidates => {
            // Crisp geometric 'Z' macOS-style IME monogram
            let half = 4.2;
            cr.new_path();
            cr.move_to(cx - half, cy - half + 0.3);
            cr.line_to(cx + half, cy - half + 0.3);
            cr.line_to(cx - half, cy + half - 0.3);
            cr.line_to(cx + half, cy + half - 0.3);
            cr.set_line_width(1.65);
            cr.stroke().ok();
        }
        BadgeIcon::Stream => {
            // SF `bolt.fill` lightning bolt
            cr.new_path();
            cr.move_to(cx + 0.9, cy - 5.2);
            cr.line_to(cx - 3.4, cy + 0.5);
            cr.line_to(cx - 0.1, cy + 0.5);
            cr.line_to(cx - 0.9, cy + 5.2);
            cr.line_to(cx + 3.4, cy - 0.5);
            cr.line_to(cx + 0.1, cy - 0.5);
            cr.close_path();
            cr.fill().ok();
        }
        BadgeIcon::Semantic => {
            // SF `sparkles` 4-point star + companion micro-star
            let r = 5.0;
            let k = 1.05;
            cr.new_path();
            cr.move_to(cx - 0.9, cy - r);
            cr.curve_to(cx - 0.9 + k, cy - k, cx - 0.9 + k, cy - k, cx - 0.9 + r, cy);
            cr.curve_to(cx - 0.9 + k, cy + k, cx - 0.9 + k, cy + k, cx - 0.9, cy + r);
            cr.curve_to(cx - 0.9 - k, cy + k, cx - 0.9 - k, cy + k, cx - 0.9 - r, cy);
            cr.curve_to(cx - 0.9 - k, cy - k, cx - 0.9 - k, cy - k, cx - 0.9, cy - r);
            cr.close_path();
            cr.fill().ok();

            let (sx, sy, sr) = (cx + 4.0, cy - 3.8, 2.0);
            cr.new_path();
            cr.move_to(sx, sy - sr);
            cr.line_to(sx + sr * 0.34, sy - sr * 0.34);
            cr.line_to(sx + sr, sy);
            cr.line_to(sx + sr * 0.34, sy + sr * 0.34);
            cr.line_to(sx, sy + sr);
            cr.line_to(sx - sr * 0.34, sy + sr * 0.34);
            cr.line_to(sx - sr, sy);
            cr.line_to(sx - sr * 0.34, sy - sr * 0.34);
            cr.close_path();
            cr.fill().ok();
        }
        BadgeIcon::Check => {
            // SF `checkmark`
            cr.new_path();
            cr.move_to(cx - 4.0, cy + 0.3);
            cr.line_to(cx - 1.2, cy + 3.2);
            cr.line_to(cx + 4.4, cy - 3.0);
            cr.set_line_width(1.75);
            cr.stroke().ok();
        }
        BadgeIcon::Privacy => {
            // SF `lock.fill`
            draw_rounded_rect(cr, cx - 3.8, cy - 0.7, 7.6, 5.4, 1.5);
            cr.fill().ok();
            cr.new_path();
            cr.arc(cx, cy - 1.1, 2.5, PI, 2.0 * PI);
            cr.set_line_width(1.4);
            cr.stroke().ok();
        }
    }
}

/// Draws a sleek SF-Symbol-style right arrow (`→`) centered vertically on `center_y`.
fn draw_vector_arrow(cr: &Context, x: f64, center_y: f64, color: Rgba) {
    set_rgba(cr, with_alpha(color, 0.85));
    cr.set_line_width(1.35);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    let x1 = x + 1.5;
    let x2 = x + ARROW_W - 1.5;
    cr.new_path();
    cr.move_to(x1, center_y);
    cr.line_to(x2, center_y);
    cr.move_to(x2 - 3.1, center_y - 2.9);
    cr.line_to(x2, center_y);
    cr.line_to(x2 - 3.1, center_y + 2.9);
    cr.stroke().ok();
}

/// Draws a native macOS-style pagination chevron (`‹` or `›`) centered on `(x + CHEVRON_W/2, center_y)`.
fn draw_chevron(cr: &Context, x: f64, center_y: f64, right: bool, color: Rgba) {
    let cx = x + CHEVRON_W / 2.0;
    let dx = if right { 2.0 } else { -2.0 };
    set_rgba(cr, color);
    cr.set_line_width(1.35);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    cr.new_path();
    cr.move_to(cx - dx, center_y - 3.4);
    cr.line_to(cx + dx, center_y);
    cr.line_to(cx - dx, center_y + 3.4);
    cr.stroke().ok();
}

fn measure_keycap(cr: &Context, theme: &ThemeConfig, label: &str) -> f64 {
    let pt = (theme.badge_font_size - 0.5).max(9.5);
    let lay = make_layout(cr, &theme.font_family, pt, pango::Weight::Medium, label);
    let (tw, _) = lay.pixel_size();
    let pad_x = if label.chars().count() == 1 { 6.0 } else { 6.5 };
    (tw as f64 + pad_x * 2.0).max(20.0)
}

/// Draws a uniform-height (`KEYCAP_H = 20px`) macOS keyboard shortcut cap.
fn draw_keycap(cr: &Context, theme: &ThemeConfig, x: f64, center_y: f64, label: &str) -> f64 {
    let pt = (theme.badge_font_size - 0.5).max(9.5);
    let lay = make_layout(cr, &theme.font_family, pt, pango::Weight::Medium, label);
    let (tw, th) = lay.pixel_size();
    let pad_x = if label.chars().count() == 1 { 6.0 } else { 6.5 };
    let kw = (tw as f64 + pad_x * 2.0).max(20.0);
    let top = center_y - KEYCAP_H / 2.0;

    draw_rounded_rect(cr, x, top, kw, KEYCAP_H, 5.0);
    set_rgba(cr, theme.keycap_bg_rgba());
    cr.fill_preserve().ok();
    set_rgba(cr, theme.keycap_border_rgba());
    cr.set_line_width(0.8);
    cr.stroke().ok();

    set_rgba(cr, with_alpha(theme.text_rgba(), 0.88));
    cr.move_to(x + (kw - tw as f64) / 2.0, center_y - th as f64 / 2.0 - 0.5);
    pangocairo::functions::show_layout(cr, &lay);
    kw
}

/// Draws the signature macOS translucent panel with soft multi-layer floating shadow & top glass rim.
fn draw_macos_panel(
    cr: &Context,
    px: f64,
    py: f64,
    pw: f64,
    ph: f64,
    theme: &ThemeConfig,
    accent: AccentKind,
) -> Result<()> {
    let radius = theme.border_radius.clamp(6.0, 14.0);
    let bg = theme.bg_rgba();
    let light = is_light_bg(bg);

    // 1. Soft 3-layer macOS NSPanel floating shadow
    for (spread, dy, alpha) in [
        (3.5, 4.5, if light { 0.05 } else { 0.14 }),
        (1.8, 2.5, if light { 0.08 } else { 0.22 }),
        (0.5, 1.0, if light { 0.10 } else { 0.28 }),
    ] {
        draw_rounded_rect(
            cr,
            px - spread,
            py - spread * 0.4 + dy,
            pw + spread * 2.0,
            ph + spread * 1.4,
            radius + spread * 0.6,
        );
        cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
        cr.fill()?;
    }

    // 2. Main translucent macOS vibrancy surface
    draw_rounded_rect(cr, px, py, pw, ph, radius);
    set_rgba(cr, bg);
    cr.fill_preserve()?;

    // Subtle vertical glass sheen (gives authentic macOS NSVisualEffectView depth)
    let sheen = LinearGradient::new(px, py, px, py + ph * 0.55);
    if light {
        sheen.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.35);
        sheen.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    } else {
        sheen.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.045);
        sheen.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    }
    cr.set_source(&sheen)?;
    cr.fill()?;

    // 3. Crisp outer hairline border (semantic / privacy softly tinted; normal clean hairline)
    let bw = theme.border_width.clamp(0.75, 1.5);
    let border_col = match accent {
        AccentKind::Semantic => with_alpha(theme.semantic_rgba(), 0.55),
        AccentKind::Privacy => with_alpha(theme.privacy_rgba(), 0.55),
        AccentKind::Normal => theme.border_rgba(),
    };
    draw_rounded_rect(cr, px + 0.5, py + 0.5, pw - 1.0, ph - 1.0, (radius - 0.5).max(4.0));
    set_rgba(cr, border_col);
    cr.set_line_width(bw);
    cr.stroke()?;

    // 4. Inner 0.75px macOS glass specular rim (dark mode signature detail)
    if !light {
        draw_rounded_rect(
            cr,
            px + 1.35,
            py + 1.35,
            pw - 2.7,
            ph - 2.7,
            (radius - 1.2).max(3.5),
        );
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.05);
        cr.set_line_width(0.75);
        cr.stroke()?;
    }

    Ok(())
}

/// Renders the macOS-styled floating IME panel into premultiplied ARGB8888 pixels at the exact
/// fractional Wayland scale (`scale_120 / 120.0`, e.g. `160/120 = 1.333x`, `150/120 = 1.25x`).
pub fn render_capsule_argb(
    theme: &ThemeConfig,
    content: &PopupContent,
    scale_120: u32,
) -> Result<(i32, i32, i32, i32, Vec<u8>)> {
    let scale_f = (scale_120 as f64 / 120.0).clamp(1.0, 4.0);
    let scratch = ImageSurface::create(Format::ARgb32, 1, 1)?;
    let mcr = Context::new(&scratch)?;

    // Shared typographic reference metrics (single source of truth for EVERY baseline!)
    let ref_lay = make_layout(
        &mcr,
        &theme.font_family,
        theme.font_size,
        pango::Weight::Normal,
        "测试Ag",
    );
    let ref_h = ref_lay.pixel_size().1 as f64;
    let ref_baseline = ref_lay.baseline() as f64 / pango::SCALE as f64;

    let row_h = (ref_h + 7.0).max(26.0).round();
    let pad_x = theme.padding_x.clamp(6.0, 16.0);
    let pad_y = theme.padding_y.clamp(4.0, 12.0);
    let seg_gap = theme.item_gap.clamp(5.0, 14.0);
    let cell_pad_x = 8.0;
    let cell_num_gap = 4.5;
    let cell_gap = 2.0;

    // Pre-measure exact symmetric panel dimensions (ZERO lopsided padding!)
    let (panel_w, panel_h, has_preedit_row, preedit_row_h) = match content {
        PopupContent::Hidden => {
            return Ok((1, 1, 1, 1, vec![0; 4]));
        }
        PopupContent::Segments { segments, .. } => {
            let mut inner_w = ICON_BOX;
            for seg in segments {
                inner_w += seg_gap;
                match seg {
                    CapsuleSegment::Text { text, bold, .. } => {
                        let w_wt = if *bold {
                            pango::Weight::Semibold
                        } else {
                            pango::Weight::Normal
                        };
                        let lay = make_layout(&mcr, &theme.font_family, theme.font_size, w_wt, text);
                        inner_w += lay.pixel_size().0 as f64;
                    }
                    CapsuleSegment::Arrow { .. } => {
                        inner_w += ARROW_W;
                    }
                    CapsuleSegment::Keycap(lbl) => {
                        inner_w += measure_keycap(&mcr, theme, lbl);
                    }
                    CapsuleSegment::Divider => {
                        inner_w += DIVIDER_W;
                    }
                }
            }
            let pw = (pad_x * 2.0 + inner_w).clamp(96.0, 1200.0).ceil();
            let ph = (pad_y * 2.0 + row_h).ceil();
            (pw, ph, false, 0.0)
        }
        PopupContent::Candidates {
            preedit,
            candidates,
            page_label,
            show_page_keys,
            ..
        } => {
            // Measure candidate row width symmetrically
            let mut cand_inner_w = 0.0;
            if preedit.is_empty() {
                // Single-row mode (Stream Tab picker): leading Zeta icon in candidate row
                cand_inner_w += ICON_BOX + seg_gap;
            }
            for (idx, c) in candidates.iter().enumerate() {
                let num_str = format!("{}", idx + 1);
                let num_lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    theme.badge_font_size,
                    pango::Weight::Medium,
                    &num_str,
                );
                // Measure with Semibold so selection never causes horizontal jitter!
                let txt_lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    theme.font_size,
                    pango::Weight::Medium,
                    &c.text,
                );
                let cell_w = cell_pad_x * 2.0
                    + num_lay.pixel_size().0 as f64
                    + cell_num_gap
                    + txt_lay.pixel_size().0 as f64;
                if idx > 0 {
                    cand_inner_w += cell_gap;
                }
                cand_inner_w += cell_w;
            }
            if page_label.is_some() || *show_page_keys {
                cand_inner_w += seg_gap + DIVIDER_W + seg_gap;
                if *show_page_keys {
                    cand_inner_w += CHEVRON_W;
                }
                if let Some(pl) = page_label {
                    let p_lay = make_layout(
                        &mcr,
                        &theme.font_family,
                        theme.badge_font_size,
                        pango::Weight::Medium,
                        pl,
                    );
                    cand_inner_w += 3.0 + p_lay.pixel_size().0 as f64 + 3.0;
                }
                if *show_page_keys {
                    cand_inner_w += CHEVRON_W;
                }
            }

            if !preedit.is_empty() {
                // Authentic macOS 2-row panel: Top pinyin preedit row + hairline + Bottom candidate row
                let p_lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    theme.font_size,
                    pango::Weight::Medium,
                    preedit,
                );
                let preedit_inner_w = ICON_BOX + seg_gap + p_lay.pixel_size().0 as f64 + 8.0;
                let pw = (pad_x * 2.0 + cand_inner_w.max(preedit_inner_w))
                    .clamp(150.0, 1500.0)
                    .ceil();
                let pre_h = (ref_h + 4.0).max(22.0).round();
                // Exact symmetric vertical rhythm around the hairline divider
                let ph = (pad_y + pre_h + pad_y + 1.0 + pad_y + row_h + pad_y).ceil();
                (pw, ph, true, pre_h)
            } else {
                let pw = (pad_x * 2.0 + cand_inner_w).clamp(120.0, 1500.0).ceil();
                let ph = (pad_y * 2.0 + row_h).ceil();
                (pw, ph, false, 0.0)
            }
        }
    };

    let logical_w = (panel_w + SHADOW_PAD_X * 2.0).ceil() as i32;
    let logical_h = (panel_h + SHADOW_PAD_TOP + SHADOW_PAD_BOTTOM).ceil() as i32;

    // Render crisp 1:1 physical-pixel ARGB8888 surface at exact fractional scale
    let phys_w = ((logical_w as f64) * scale_f).round().max(1.0) as i32;
    let phys_h = ((logical_h as f64) * scale_f).round().max(1.0) as i32;
    let mut surface = ImageSurface::create(Format::ARgb32, phys_w, phys_h)?;
    {
        let cr = Context::new(&surface)?;
        let mut fopts = FontOptions::new()?;
        fopts.set_antialias(Antialias::Gray);
        fopts.set_hint_style(HintStyle::Slight);
        fopts.set_hint_metrics(HintMetrics::On);
        cr.set_font_options(&fopts);
        cr.scale(
            phys_w as f64 / logical_w as f64,
            phys_h as f64 / logical_h as f64,
        );

        cr.set_operator(cairo::Operator::Clear);
        cr.paint()?;
        cr.set_operator(cairo::Operator::Over);

        let px = SHADOW_PAD_X;
        let py = SHADOW_PAD_TOP;
        let light = is_light_bg(theme.bg_rgba());

        let panel_accent = match content {
            PopupContent::Segments { accent, .. } => *accent,
            _ => AccentKind::Normal,
        };
        draw_macos_panel(&cr, px, py, panel_w, panel_h, theme, panel_accent)?;

        match content {
            PopupContent::Hidden => {}
            PopupContent::Segments {
                icon,
                accent,
                segments,
            } => {
                let row_cy = py + panel_h / 2.0;
                // Optical CJK + Latin baseline (compensates for Pango descender box padding)
                let baseline_y = row_cy - ref_h / 2.0 + ref_baseline - 0.8;
                let mut x = px + pad_x;

                draw_icon_badge(&cr, x, row_cy, *icon, accent_rgba(theme, *accent), light);
                x += ICON_BOX;

                for seg in segments {
                    x += seg_gap;
                    match seg {
                        CapsuleSegment::Text {
                            text,
                            muted,
                            bold,
                            strike,
                            accent: txt_acc,
                        } => {
                            let w_wt = if *bold {
                                pango::Weight::Semibold
                            } else {
                                pango::Weight::Normal
                            };
                            let lay =
                                make_layout(&cr, &theme.font_family, theme.font_size, w_wt, text);
                            let tw = lay.pixel_size().0 as f64;
                            let col = if let Some(acc) = txt_acc {
                                accent_rgba(theme, *acc)
                            } else if *muted {
                                theme.muted_rgba()
                            } else {
                                theme.text_rgba()
                            };
                            set_rgba(&cr, col);
                            draw_text_on_baseline(&cr, &lay, x, baseline_y);
                            if *strike {
                                set_rgba(&cr, with_alpha(theme.muted_rgba(), 0.55));
                                cr.set_line_width(1.0);
                                cr.move_to(x, row_cy + 0.5);
                                cr.line_to(x + tw, row_cy + 0.5);
                                cr.stroke()?;
                            }
                            x += tw;
                        }
                        CapsuleSegment::Arrow { accent: arr_acc } => {
                            draw_vector_arrow(&cr, x, row_cy, accent_rgba(theme, *arr_acc));
                            x += ARROW_W;
                        }
                        CapsuleSegment::Keycap(lbl) => {
                            let kw = draw_keycap(&cr, theme, x, row_cy, lbl);
                            x += kw;
                        }
                        CapsuleSegment::Divider => {
                            set_rgba(&cr, with_alpha(theme.border_rgba(), 0.95));
                            cr.set_line_width(DIVIDER_W);
                            cr.move_to(x + 0.5, row_cy - 7.0);
                            cr.line_to(x + 0.5, row_cy + 7.0);
                            cr.stroke()?;
                            x += DIVIDER_W;
                        }
                    }
                }
            }
            PopupContent::Candidates {
                preedit,
                candidates,
                selected_index,
                page_label,
                show_page_keys,
            } => {
                // 1. Optional top Preedit Row (authentic macOS 2-row Pinyin panel)
                let cand_row_cy = if has_preedit_row {
                    let pre_cy = py + pad_y + preedit_row_h / 2.0;
                    let pre_baseline_y = pre_cy - ref_h / 2.0 + ref_baseline - 0.8;
                    let mut px_cur = px + pad_x;

                    draw_icon_badge(
                        &cr,
                        px_cur,
                        pre_cy,
                        BadgeIcon::Candidates,
                        theme.accent_rgba(),
                        light,
                    );
                    px_cur += ICON_BOX + seg_gap;

                    let p_lay = make_layout(
                        &cr,
                        &theme.font_family,
                        theme.font_size,
                        pango::Weight::Medium,
                        preedit,
                    );
                    let pw = p_lay.pixel_size().0 as f64;
                    set_rgba(&cr, theme.text_rgba());
                    draw_text_on_baseline(&cr, &p_lay, px_cur, pre_baseline_y);

                    // Subtle macOS vertical accent caret at end of preedit
                    let caret_x = px_cur + pw + 2.5;
                    set_rgba(&cr, theme.accent_rgba());
                    cr.set_line_width(1.5);
                    cr.set_line_cap(LineCap::Round);
                    cr.move_to(caret_x, pre_cy - 6.5);
                    cr.line_to(caret_x, pre_cy + 6.5);
                    cr.stroke()?;

                    // Full-width macOS horizontal hairline separator
                    let sep_y = py + pad_y + preedit_row_h + pad_y + 0.5;
                    set_rgba(
                        &cr,
                        if light {
                            Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.09 }
                        } else {
                            Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.09 }
                        },
                    );
                    cr.set_line_width(0.8);
                    cr.move_to(px + 1.0, sep_y);
                    cr.line_to(px + panel_w - 1.0, sep_y);
                    cr.stroke()?;

                    sep_y + 0.5 + pad_y + row_h / 2.0
                } else {
                    py + panel_h / 2.0
                };

                // 2. Candidate Row (uniform cell height = row_h, single shared optical baseline!)
                let cand_baseline_y = cand_row_cy - ref_h / 2.0 + ref_baseline - 0.8;
                let mut x = px + pad_x;

                if !has_preedit_row {
                    draw_icon_badge(
                        &cr,
                        x,
                        cand_row_cy,
                        BadgeIcon::Candidates,
                        theme.accent_rgba(),
                        light,
                    );
                    x += ICON_BOX + seg_gap;
                }

                let cell_radius = (theme.border_radius - 4.0).clamp(5.0, 7.0);
                for (idx, cand) in candidates.iter().enumerate() {
                    let selected = idx == *selected_index;
                    let num_str = format!("{}", idx + 1);
                    let num_lay = make_layout(
                        &cr,
                        &theme.font_family,
                        theme.badge_font_size,
                        pango::Weight::Medium,
                        &num_str,
                    );
                    let txt_lay = make_layout(
                        &cr,
                        &theme.font_family,
                        theme.font_size,
                        pango::Weight::Medium,
                        &cand.text,
                    );
                    let nw = num_lay.pixel_size().0 as f64;
                    let tw = txt_lay.pixel_size().0 as f64;
                    let cell_w = cell_pad_x * 2.0 + nw + cell_num_gap + tw;

                    if selected {
                        draw_rounded_rect(
                            &cr,
                            x,
                            cand_row_cy - row_h / 2.0,
                            cell_w,
                            row_h,
                            cell_radius,
                        );
                        set_rgba(&cr, theme.accent_rgba());
                        cr.fill()?;
                    }

                    // Candidate number & text on EXACT SAME baseline
                    let num_col = if selected {
                        with_alpha(theme.accent_text_rgba(), 0.78)
                    } else {
                        theme.muted_rgba()
                    };
                    set_rgba(&cr, num_col);
                    draw_text_on_baseline(&cr, &num_lay, x + cell_pad_x, cand_baseline_y);

                    let txt_col = if selected {
                        theme.accent_text_rgba()
                    } else {
                        theme.text_rgba()
                    };
                    set_rgba(&cr, txt_col);
                    draw_text_on_baseline(
                        &cr,
                        &txt_lay,
                        x + cell_pad_x + nw + cell_num_gap,
                        cand_baseline_y,
                    );

                    x += cell_w + cell_gap;
                }

                // 3. macOS-style pagination chevrons on right end (`‹ 1/3 ›`)
                if page_label.is_some() || *show_page_keys {
                    x += seg_gap - cell_gap;
                    set_rgba(&cr, with_alpha(theme.border_rgba(), 0.95));
                    cr.set_line_width(DIVIDER_W);
                    cr.move_to(x + 0.5, cand_row_cy - 7.0);
                    cr.line_to(x + 0.5, cand_row_cy + 7.0);
                    cr.stroke()?;
                    x += DIVIDER_W + seg_gap;

                    let chevron_col = with_alpha(theme.muted_rgba(), 0.85);
                    if *show_page_keys {
                        draw_chevron(&cr, x, cand_row_cy, false, chevron_col);
                        x += CHEVRON_W;
                    }
                    if let Some(pl) = page_label {
                        let p_lay = make_layout(
                            &cr,
                            &theme.font_family,
                            theme.badge_font_size,
                            pango::Weight::Medium,
                            pl,
                        );
                        set_rgba(&cr, theme.muted_rgba());
                        draw_text_on_baseline(&cr, &p_lay, x + 3.0, cand_baseline_y);
                        x += 3.0 + p_lay.pixel_size().0 as f64 + 3.0;
                    }
                    if *show_page_keys {
                        draw_chevron(&cr, x, cand_row_cy, true, chevron_col);
                    }
                }
            }
        }
    }

    surface.flush();
    let data = surface.data()?;
    Ok((logical_w, logical_h, phys_w, phys_h, data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::{CandidateLang, CandidateSource};

    #[test]
    fn parses_hints_into_clean_icon_arrow_keycap_segments() {
        let sem = PopupContent::from_hint(
            "语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)",
            true,
        );
        match sem {
            PopupContent::Segments {
                icon,
                accent,
                segments,
            } => {
                assert_eq!(icon, BadgeIcon::Semantic);
                assert_eq!(accent, AccentKind::Semantic);
                assert!(segments.iter().any(|s| matches!(s, CapsuleSegment::Arrow { .. })));
                assert!(
                    segments
                        .iter()
                        .any(|s| matches!(s, CapsuleSegment::Keycap(k) if k == "Alt ↵"))
                );
                assert!(!segments.iter().any(|s| matches!(s, CapsuleSegment::Text { text, .. } if text.contains("语义建议"))));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn renders_semantic_hint_and_candidate_capsules_to_nonempty_argb() {
        let theme = ThemeConfig::preset("macos-dark");

        let content1 = PopupContent::from_hint(
            "语义建议: 予以验证 → 语义验证 (Alt+Return 采纳)",
            true,
        );
        let (w1, h1, pw1, ph1, bytes1) = render_capsule_argb(&theme, &content1, 160).unwrap();
        assert!(w1 > 100 && h1 > 20);
        assert_eq!(bytes1.len(), (pw1 * ph1 * 4) as usize);
        assert!(bytes1.iter().any(|&b| b != 0));

        let (w2, h2, pw2, ph2, bytes2) = render_capsule_argb(
            &theme,
            &PopupContent::Candidates {
                preedit: "yijianchehui".into(),
                candidates: vec![
                    Candidate {
                        text: "意见撤回".into(),
                        raw_input: "yijianchehui".into(),
                        lang: CandidateLang::Chinese,
                        score: 1.0,
                        source: CandidateSource::Rime,
                        comment: None,
                    },
                    Candidate {
                        text: "一键撤回".into(),
                        raw_input: "yijianchehui".into(),
                        lang: CandidateLang::Chinese,
                        score: 0.9,
                        source: CandidateSource::Rime,
                        comment: None,
                    },
                ],
                selected_index: 1,
                page_label: Some("1/3".into()),
                show_page_keys: true,
            },
            150,
        )
        .unwrap();
        assert!(w2 > 140 && h2 > 40);
        assert_eq!(bytes2.len(), (pw2 * ph2 * 4) as usize);
        assert!(bytes2.iter().any(|&b| b != 0));
    }

    #[test]
    #[ignore]
    fn render_macos_popup_gallery() {
        let out_path = std::env::var("ZETA_PREVIEW_PNG")
            .unwrap_or_else(|_| "/tmp/zeta-macos-popup-gallery.png".into());
        let scale_120 = 240u32; // 2x retina for razor-sharp visual review

        let sample_cands = vec![
            Candidate {
                text: "意见撤回".into(),
                raw_input: "yijianchehui".into(),
                lang: CandidateLang::Chinese,
                score: 1.0,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "一键撤回".into(),
                raw_input: "yijianchehui".into(),
                lang: CandidateLang::Chinese,
                score: 0.95,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "GitHub".into(),
                raw_input: "yijianchehui".into(),
                lang: CandidateLang::English,
                score: 0.9,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "一件撤回".into(),
                raw_input: "yijianchehui".into(),
                lang: CandidateLang::Chinese,
                score: 0.85,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "一箭撤回".into(),
                raw_input: "yijianchehui".into(),
                lang: CandidateLang::Chinese,
                score: 0.8,
                source: CandidateSource::Rime,
                comment: None,
            },
        ];

        let items = vec![
            PopupContent::Candidates {
                preedit: "yijian'chehui".into(),
                candidates: sample_cands.clone(),
                selected_index: 1,
                page_label: Some("1/3".into()),
                show_page_keys: true,
            },
            PopupContent::Candidates {
                preedit: String::new(),
                candidates: sample_cands,
                selected_index: 1,
                page_label: Some("1/3".into()),
                show_page_keys: true,
            },
            PopupContent::from_hint("已替换 → 上传到 Github · Tab 换词(上传到 GitHub) · Alt+BS 撤销", false),
            PopupContent::from_hint("语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)", true),
            PopupContent::from_hint("已修正: 无赶方案 → 无感方案 (Alt+BS撤回)", false),
        ];

        // Composite Dark half (top) + Light half (bottom)
        let canvas_w = 1360;
        let canvas_h = 1340;
        let mut canvas = ImageSurface::create(Format::ARgb32, canvas_w, canvas_h).unwrap();
        {
            let cr = Context::new(&canvas).unwrap();

            // Dark desktop background (top half)
            cr.set_source_rgb(0.08, 0.08, 0.095);
            cr.rectangle(0.0, 0.0, canvas_w as f64, (canvas_h / 2) as f64);
            cr.fill().unwrap();

            // Light desktop background (bottom half)
            cr.set_source_rgb(0.91, 0.92, 0.94);
            cr.rectangle(0.0, (canvas_h / 2) as f64, canvas_w as f64, (canvas_h / 2) as f64);
            cr.fill().unwrap();

            for (half_idx, preset) in ["macos-dark", "macos-light"].iter().enumerate() {
                let theme = ThemeConfig::preset(preset);
                let mut y = (half_idx as i32) * (canvas_h / 2) + 28;
                for item in &items {
                    let (_, _, pw, ph, bytes) = render_capsule_argb(&theme, item, scale_120).unwrap();
                    let img = ImageSurface::create_for_data(bytes, Format::ARgb32, pw, ph, pw * 4).unwrap();
                    cr.set_source_surface(&img, 40.0, y as f64).unwrap();
                    cr.paint().unwrap();
                    y += ph + 8;
                }
            }
        }
        canvas.flush();
        let data = canvas.data().unwrap();
        // Write PPM (P6) directly so zero extra crates are needed!
        let mut out = Vec::with_capacity((canvas_w * canvas_h * 3 + 32) as usize);
        let header = format!("P6\n{canvas_w} {canvas_h}\n255\n");
        out.extend_from_slice(header.as_bytes());
        for px in data.chunks_exact(4) {
            // Cairo ARgb32 on little-endian is [B, G, R, A]
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
        }
        std::fs::write(&out_path, &out).unwrap();
    }
}
