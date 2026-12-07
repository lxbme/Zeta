use std::f64::consts::PI;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use cairo::{Antialias, Context, FontOptions, Format, HintMetrics, HintStyle, ImageSurface, LineCap, LineJoin};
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
const BADGE_SIZE: f64 = 20.0;
const ARROW_WIDTH: f64 = 15.0;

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
    /// Tactile mini keyboard keycap chip (`Tab`, `Alt ↵`, `Alt ⌫`, `-`, `=`).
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
    /// (vector icon badge + crisp vector arrow + styled `Kbd` keycaps).
    pub fn from_hint(raw: &str, is_semantic_suggestion: bool) -> Self {
        let trimmed = raw.trim();

        // 1. Semantic suggestion: "语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)"
        if let Some(rest) = trimmed.strip_prefix("语义建议:").or_else(|| trimmed.strip_prefix("语义建议：")) {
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
        if let Some(rest) = trimmed.strip_prefix("已修正:").or_else(|| trimmed.strip_prefix("已修正：")) {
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

        // 3. Undo/flip: "已切换 → nihao"
        if let Some(rest) = trimmed.strip_prefix("已切换") {
            let target = rest.trim().trim_start_matches(['→', ':', '：']).trim();
            return Self::Segments {
                icon: BadgeIcon::Check,
                accent: AccentKind::Normal,
                segments: vec![CapsuleSegment::Text {
                    text: target.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }],
            };
        }

        // 4. Direct pick confirmation: "已选 一键撤回 (本轮已记住)"
        if let Some(rest) = trimmed.strip_prefix("已选") {
            let (chosen, _) = split_trailing_parens(rest.trim());
            return Self::Segments {
                icon: BadgeIcon::Check,
                accent: AccentKind::Normal,
                segments: vec![CapsuleSegment::Text {
                    text: chosen.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }],
            };
        }

        // 5. Stream-replace post-commit hint: "上传到 Github (Tab→sh 昂传到 Github · Alt+BS撤回)"
        let (main_text, paren_opt) = split_trailing_parens(trimmed);
        let mut segments = vec![CapsuleSegment::Text {
            text: main_text.to_string(),
            muted: false,
            bold: true,
            strike: false,
            accent: None,
        }];
        if let Some(inner) = paren_opt {
            let mut next_alt: Option<&str> = None;
            let mut has_undo = false;
            for part in inner.split('·').map(str::trim) {
                if let Some(alt) = part.strip_prefix("Tab→").or_else(|| part.strip_prefix("Tab->")) {
                    let a = alt.trim();
                    if !a.is_empty() {
                        next_alt = Some(a);
                    }
                } else if part.contains("Alt+BS") || part.contains("撤回") {
                    has_undo = true;
                }
            }
            if next_alt.is_some() || has_undo {
                segments.push(CapsuleSegment::Divider);
            }
            if let Some(alt) = next_alt {
                segments.push(CapsuleSegment::Keycap("Tab".into()));
                segments.push(CapsuleSegment::Text {
                    text: alt.to_string(),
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
/// minimal, borderless, themeable 1-line floating capsule with HiDPI Cairo + Pango.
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
            // Integer-scale fallback when compositor does not advertise wp_viewporter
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
                // Exact 1:1 physical-pixel rendering via wp_fractional_scale_v1 + wp_viewporter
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
    bold: bool,
    text: &str,
) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = FontDescription::from_string(font_family);
    desc.set_size((pt_size * pango::SCALE as f64) as i32);
    if bold {
        desc.set_weight(pango::Weight::Semibold);
    }
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    layout
}

/// Draws a soft-tinted squircle icon badge containing a crisp Cairo vector glyph (no text!).
fn draw_icon_badge(
    cr: &Context,
    x: f64,
    center_y: f64,
    icon: BadgeIcon,
    color: Rgba,
) {
    let top = center_y - BADGE_SIZE / 2.0;
    // Soft translucent squircle container
    draw_rounded_rect(cr, x, top, BADGE_SIZE, BADGE_SIZE, 6.0);
    set_rgba(cr, with_alpha(color, 0.18));
    cr.fill_preserve().ok();
    set_rgba(cr, with_alpha(color, 0.38));
    cr.set_line_width(0.8);
    cr.stroke().ok();

    let cx = x + BADGE_SIZE / 2.0;
    let cy = center_y;
    set_rgba(cr, color);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    match icon {
        BadgeIcon::Stream => {
            // Crisp geometric lightning bolt (instant "stream/fast" cue)
            cr.new_path();
            cr.move_to(cx + 1.1, cy - 5.5);
            cr.line_to(cx - 3.6, cy + 0.6);
            cr.line_to(cx - 0.1, cy + 0.6);
            cr.line_to(cx - 1.1, cy + 5.5);
            cr.line_to(cx + 3.6, cy - 0.6);
            cr.line_to(cx + 0.1, cy - 0.6);
            cr.close_path();
            cr.fill().ok();
        }
        BadgeIcon::Semantic => {
            // 4-point AI sparkle star (cubic curves) + tiny companion star
            let r = 5.4;
            let k = 1.15;
            cr.new_path();
            cr.move_to(cx - 0.8, cy - r);
            cr.curve_to(cx - 0.8 + k, cy - k, cx - 0.8 + k, cy - k, cx - 0.8 + r, cy);
            cr.curve_to(cx - 0.8 + k, cy + k, cx - 0.8 + k, cy + k, cx - 0.8, cy + r);
            cr.curve_to(cx - 0.8 - k, cy + k, cx - 0.8 - k, cy + k, cx - 0.8 - r, cy);
            cr.curve_to(cx - 0.8 - k, cy - k, cx - 0.8 - k, cy - k, cx - 0.8, cy - r);
            cr.close_path();
            cr.fill().ok();

            // Tiny secondary sparkle top-right
            let sx = cx + 4.3;
            let sy = cy - 4.1;
            let sr = 1.9;
            cr.new_path();
            cr.move_to(sx, sy - sr);
            cr.line_to(sx + 0.55, sy - 0.55);
            cr.line_to(sx + sr, sy);
            cr.line_to(sx + 0.55, sy + 0.55);
            cr.line_to(sx, sy + sr);
            cr.line_to(sx - 0.55, sy + 0.55);
            cr.line_to(sx - sr, sy);
            cr.line_to(sx - 0.55, sy - 0.55);
            cr.close_path();
            cr.fill().ok();
        }
        BadgeIcon::Check => {
            // Crisp checkmark
            cr.set_line_width(1.9);
            cr.new_path();
            cr.move_to(cx - 4.2, cy + 0.2);
            cr.line_to(cx - 1.2, cy + 3.4);
            cr.line_to(cx + 4.5, cy - 3.3);
            cr.stroke().ok();
        }
        BadgeIcon::Candidates => {
            // 3 neat horizontal list bars with bullet dots
            cr.set_line_width(1.45);
            for dy in [-3.4, 0.0, 3.4] {
                cr.arc(cx - 4.0, cy + dy, 0.85, 0.0, 2.0 * PI);
                cr.fill().ok();
                cr.move_to(cx - 1.4, cy + dy);
                cr.line_to(cx + 4.4, cy + dy);
                cr.stroke().ok();
            }
        }
        BadgeIcon::Privacy => {
            // Clean shield outline
            cr.set_line_width(1.5);
            cr.new_path();
            cr.move_to(cx, cy - 5.2);
            cr.line_to(cx + 4.4, cy - 3.3);
            cr.line_to(cx + 4.4, cy + 0.4);
            cr.curve_to(cx + 4.4, cy + 3.2, cx + 2.2, cy + 4.6, cx, cy + 5.4);
            cr.curve_to(cx - 2.2, cy + 4.6, cx - 4.4, cy + 3.2, cx - 4.4, cy + 0.4);
            cr.line_to(cx - 4.4, cy - 3.3);
            cr.close_path();
            cr.stroke().ok();
        }
    }
}

/// Draws a sleek, optically centered Cairo vector arrow (horizontal shaft + open chevron tip).
fn draw_vector_arrow(cr: &Context, x: f64, center_y: f64, color: Rgba) {
    let x0 = x + 1.5;
    let x1 = x + ARROW_WIDTH - 1.5;
    let head = 3.5;

    set_rgba(cr, with_alpha(color, 0.85));
    cr.set_line_width(1.4);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    cr.new_path();
    cr.move_to(x0, center_y);
    cr.line_to(x1, center_y);
    cr.move_to(x1 - head, center_y - head * 0.85);
    cr.line_to(x1, center_y);
    cr.line_to(x1 - head, center_y + head * 0.85);
    cr.stroke().ok();
}

/// Measures a tactile keyboard keycap chip `(width, height)`.
fn measure_keycap(cr: &Context, theme: &ThemeConfig, label: &str) -> (f64, f64) {
    let lay = make_layout(cr, &theme.font_family, theme.badge_font_size - 0.5, true, label);
    let (tw, th) = lay.pixel_size();
    let pad_x = if label.chars().count() == 1 { 5.5 } else { 6.0 };
    let pad_y = 2.0;
    ((tw as f64 + pad_x * 2.0).max(18.0), th as f64 + pad_y * 2.0 + 1.0)
}

/// Draws a tactile keyboard keycap chip with subtle bottom rim & crisp centered label.
fn draw_keycap(cr: &Context, theme: &ThemeConfig, x: f64, center_y: f64, label: &str) -> f64 {
    let lay = make_layout(cr, &theme.font_family, theme.badge_font_size - 0.5, true, label);
    let (tw, th) = lay.pixel_size();
    let (kw, kh) = measure_keycap(cr, theme, label);
    let top = center_y - kh / 2.0;

    // Subtle tactile bottom depth lip (1.2px darker rim underneath)
    draw_rounded_rect(cr, x, top + 1.0, kw, kh, 4.5);
    set_rgba(cr, with_alpha(theme.keycap_border_rgba(), 0.55));
    cr.fill().ok();

    // Keycap face
    draw_rounded_rect(cr, x, top, kw, kh - 1.0, 4.5);
    set_rgba(cr, theme.keycap_bg_rgba());
    cr.fill_preserve().ok();
    set_rgba(cr, theme.keycap_border_rgba());
    cr.set_line_width(0.9);
    cr.stroke().ok();

    // Label centered on keycap face
    set_rgba(cr, theme.text_rgba());
    cr.move_to(
        x + (kw - tw as f64) / 2.0,
        top + (kh - 1.0 - th as f64) / 2.0,
    );
    pangocairo::functions::show_layout(cr, &lay);
    kw
}

/// Renders the borderless 1-line capsule into premultiplied ARGB8888 pixels at the exact
/// fractional Wayland scale (`scale_120 / 120.0`, e.g. `160/120 = 1.333x`, `150/120 = 1.25x`).
fn render_capsule_argb(
    theme: &ThemeConfig,
    content: &PopupContent,
    scale_120: u32,
) -> Result<(i32, i32, i32, i32, Vec<u8>)> {
    let scale_f = (scale_120 as f64 / 120.0).clamp(1.0, 4.0);
    let scratch = ImageSurface::create(Format::ARgb32, 1, 1)?;
    let mcr = Context::new(&scratch)?;

    let pad_x = theme.padding_x;
    let pad_y = theme.padding_y;
    let gap = theme.item_gap;
    let seg_gap = (gap * 0.72).max(6.0);

    let (logical_w, logical_h) = match content {
        PopupContent::Hidden => {
            return Ok((1, 1, 1, 1, vec![0; 4]));
        }
        PopupContent::Segments { segments, .. } => {
            let mut total_w = pad_x * 2.0 + BADGE_SIZE;
            let mut max_h = BADGE_SIZE;

            for seg in segments {
                total_w += seg_gap;
                match seg {
                    CapsuleSegment::Text { text, bold, .. } => {
                        let lay = make_layout(&mcr, &theme.font_family, theme.font_size, *bold, text);
                        let (tw, th) = lay.pixel_size();
                        total_w += tw as f64;
                        max_h = max_h.max(th as f64);
                    }
                    CapsuleSegment::Arrow { .. } => {
                        total_w += ARROW_WIDTH;
                    }
                    CapsuleSegment::Keycap(lbl) => {
                        let (kw, kh) = measure_keycap(&mcr, theme, lbl);
                        total_w += kw;
                        max_h = max_h.max(kh);
                    }
                    CapsuleSegment::Divider => {
                        total_w += 3.0;
                    }
                }
            }
            let w = (total_w + 6.0).clamp(90.0, 1200.0).ceil() as i32;
            let h = (pad_y * 2.0 + max_h).ceil() as i32 + 2;
            (w, h)
        }
        PopupContent::Candidates {
            preedit,
            candidates,
            selected_index,
            page_label,
            show_page_keys,
        } => {
            let mut total_w = pad_x * 2.0 + BADGE_SIZE + gap * 0.8;
            let mut max_h = BADGE_SIZE;

            if !preedit.is_empty() {
                let p_lay = make_layout(&mcr, &theme.font_family, theme.font_size, true, preedit);
                let (pw, ph) = p_lay.pixel_size();
                total_w += pw as f64 + gap * 1.2;
                max_h = max_h.max(ph as f64);
            }
            for (idx, c) in candidates.iter().enumerate() {
                let selected = idx == *selected_index;
                let num_str = format!("{}", idx + 1);
                let num_lay =
                    make_layout(&mcr, &theme.font_family, theme.badge_font_size, true, &num_str);
                let (nw, nh) = num_lay.pixel_size();
                let txt_lay =
                    make_layout(&mcr, &theme.font_family, theme.font_size, selected, &c.text);
                let (tw, th) = txt_lay.pixel_size();
                let item_w = nw as f64 + 4.0 + tw as f64 + 12.0;
                total_w += item_w + gap * 0.45;
                max_h = max_h.max(th as f64 + 4.0).max(nh as f64 + 4.0);
            }
            if page_label.is_some() || *show_page_keys {
                total_w += seg_gap + 3.0; // divider
            }
            if let Some(pl) = page_label {
                let p_lay = make_layout(&mcr, &theme.font_family, theme.badge_font_size, false, pl);
                let (pw, ph) = p_lay.pixel_size();
                total_w += seg_gap + pw as f64;
                max_h = max_h.max(ph as f64);
            }
            if *show_page_keys {
                let (kw1, kh1) = measure_keycap(&mcr, theme, "-");
                let (kw2, kh2) = measure_keycap(&mcr, theme, "=");
                total_w += seg_gap + kw1 + 4.0 + kw2;
                max_h = max_h.max(kh1).max(kh2);
            }
            let w = (total_w + 10.0).clamp(120.0, 1600.0).ceil() as i32;
            let h = (pad_y * 2.0 + max_h).ceil() as i32 + 2;
            (w, h)
        }
    };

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

        let bw = theme.border_width.max(0.0);
        let inset = bw / 2.0 + 0.5;
        let box_w = logical_w as f64 - inset * 2.0;
        let box_h = logical_h as f64 - inset * 2.0;

        draw_rounded_rect(&cr, inset, inset, box_w, box_h, theme.border_radius);
        set_rgba(&cr, theme.bg_rgba());
        cr.fill_preserve()?;

        let border_col = match content {
            PopupContent::Segments {
                accent: AccentKind::Semantic,
                ..
            } => with_alpha(theme.semantic_rgba(), 0.75),
            PopupContent::Segments {
                accent: AccentKind::Privacy,
                ..
            } => with_alpha(theme.privacy_rgba(), 0.75),
            _ => theme.border_rgba(),
        };
        if bw > 0.0 {
            set_rgba(&cr, border_col);
            cr.set_line_width(bw);
            cr.stroke()?;
        }

        let center_y = logical_h as f64 / 2.0;

        match content {
            PopupContent::Hidden => {}
            PopupContent::Segments {
                icon,
                accent,
                segments,
            } => {
                let mut x = pad_x + 1.0;
                draw_icon_badge(&cr, x, center_y, *icon, accent_rgba(theme, *accent));
                x += BADGE_SIZE;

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
                            let lay = make_layout(
                                &cr,
                                &theme.font_family,
                                theme.font_size,
                                *bold,
                                text,
                            );
                            let (tw, th) = lay.pixel_size();
                            let col = if let Some(acc) = txt_acc {
                                accent_rgba(theme, *acc)
                            } else if *muted {
                                theme.muted_rgba()
                            } else {
                                theme.text_rgba()
                            };
                            set_rgba(&cr, col);
                            cr.move_to(x, center_y - th as f64 / 2.0);
                            pangocairo::functions::show_layout(&cr, &lay);
                            if *strike {
                                set_rgba(&cr, with_alpha(theme.muted_rgba(), 0.55));
                                cr.set_line_width(1.0);
                                cr.move_to(x, center_y + 0.5);
                                cr.line_to(x + tw as f64, center_y + 0.5);
                                cr.stroke()?;
                            }
                            x += tw as f64;
                        }
                        CapsuleSegment::Arrow { accent: arr_acc } => {
                            draw_vector_arrow(&cr, x, center_y, accent_rgba(theme, *arr_acc));
                            x += ARROW_WIDTH;
                        }
                        CapsuleSegment::Keycap(lbl) => {
                            let kw = draw_keycap(&cr, theme, x, center_y, lbl);
                            x += kw;
                        }
                        CapsuleSegment::Divider => {
                            set_rgba(&cr, with_alpha(theme.border_rgba(), 0.7));
                            cr.set_line_width(1.0);
                            cr.move_to(x + 1.5, pad_y + 3.0);
                            cr.line_to(x + 1.5, logical_h as f64 - pad_y - 3.0);
                            cr.stroke()?;
                            x += 3.0;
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
                let mut x = pad_x + 1.0;
                draw_icon_badge(
                    &cr,
                    x,
                    center_y,
                    BadgeIcon::Candidates,
                    theme.accent_rgba(),
                );
                x += BADGE_SIZE + gap * 0.8;

                if !preedit.is_empty() {
                    let p_lay =
                        make_layout(&cr, &theme.font_family, theme.font_size, true, preedit);
                    let (pw, ph) = p_lay.pixel_size();
                    set_rgba(&cr, theme.accent_rgba());
                    cr.move_to(x, center_y - ph as f64 / 2.0);
                    pangocairo::functions::show_layout(&cr, &p_lay);
                    x += pw as f64 + gap * 0.6;

                    set_rgba(&cr, with_alpha(theme.border_rgba(), 0.7));
                    cr.set_line_width(1.0);
                    cr.move_to(x, pad_y + 3.0);
                    cr.line_to(x, logical_h as f64 - pad_y - 3.0);
                    cr.stroke()?;
                    x += gap * 0.6;
                }

                for (idx, cand) in candidates.iter().enumerate() {
                    let selected = idx == *selected_index;
                    let num_str = format!("{}", idx + 1);
                    let num_lay = make_layout(
                        &cr,
                        &theme.font_family,
                        theme.badge_font_size,
                        true,
                        &num_str,
                    );
                    let (nw, nh) = num_lay.pixel_size();
                    let txt_lay = make_layout(
                        &cr,
                        &theme.font_family,
                        theme.font_size,
                        selected,
                        &cand.text,
                    );
                    let (tw, th) = txt_lay.pixel_size();
                    let item_w = nw as f64 + 4.0 + tw as f64 + 12.0;
                    let item_h = (th as f64 + 4.0).max(nh as f64 + 4.0);

                    if selected {
                        draw_rounded_rect(
                            &cr,
                            x,
                            center_y - item_h / 2.0,
                            item_w,
                            item_h,
                            (theme.border_radius - 3.5).max(5.0),
                        );
                        set_rgba(&cr, theme.accent_rgba());
                        cr.fill()?;
                    }

                    set_rgba(
                        &cr,
                        if selected {
                            theme.accent_text_rgba()
                        } else {
                            theme.muted_rgba()
                        },
                    );
                    cr.move_to(x + 6.0, center_y - nh as f64 / 2.0);
                    pangocairo::functions::show_layout(&cr, &num_lay);

                    set_rgba(
                        &cr,
                        if selected {
                            theme.accent_text_rgba()
                        } else {
                            theme.text_rgba()
                        },
                    );
                    cr.move_to(x + 6.0 + nw as f64 + 4.0, center_y - th as f64 / 2.0);
                    pangocairo::functions::show_layout(&cr, &txt_lay);

                    x += item_w + gap * 0.45;
                }

                if page_label.is_some() || *show_page_keys {
                    x += seg_gap * 0.5;
                    set_rgba(&cr, with_alpha(theme.border_rgba(), 0.7));
                    cr.set_line_width(1.0);
                    cr.move_to(x, pad_y + 3.0);
                    cr.line_to(x, logical_h as f64 - pad_y - 3.0);
                    cr.stroke()?;
                    x += seg_gap * 0.8;
                }
                if let Some(pl) = page_label {
                    let p_lay =
                        make_layout(&cr, &theme.font_family, theme.badge_font_size, false, pl);
                    let (pw, ph) = p_lay.pixel_size();
                    set_rgba(&cr, theme.muted_rgba());
                    cr.move_to(x, center_y - ph as f64 / 2.0);
                    pangocairo::functions::show_layout(&cr, &p_lay);
                    x += pw as f64 + seg_gap * 0.7;
                }
                if *show_page_keys {
                    let kw1 = draw_keycap(&cr, theme, x, center_y, "-");
                    x += kw1 + 4.0;
                    let _ = draw_keycap(&cr, theme, x, center_y, "=");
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
                assert!(segments.iter().any(|s| matches!(s, CapsuleSegment::Keycap(k) if k == "Alt ↵")));
                // Redundant label `语义建议:` must be stripped!
                assert!(!segments.iter().any(|s| matches!(s, CapsuleSegment::Text { text, .. } if text.contains("语义建议"))));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn renders_semantic_hint_and_candidate_capsules_to_nonempty_argb() {
        let theme = ThemeConfig::preset("catppuccin-mocha");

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
        assert!(w2 > 140 && h2 > 20);
        assert_eq!(bytes2.len(), (pw2 * ph2 * 4) as usize);
        assert!(bytes2.iter().any(|&b| b != 0));
    }
}
