pub mod voice;

use std::f64::consts::PI;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use cairo::{
    Antialias, Context, FontOptions, Format, HintMetrics, HintStyle, ImageSurface, LineCap,
    LineJoin,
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

// 1:1 macOS Native Pinyin IME concentric geometry constants (logical px)
const SHADOW_PAD_X: f64 = 10.0;
const SHADOW_PAD_TOP: f64 = 6.0;
const SHADOW_PAD_BOTTOM: f64 = 12.0;
const FLAT_PAD: f64 = 1.0;
const ICON_BOX: f64 = 20.0;
const KEYCAP_H: f64 = 20.0;
const ARROW_W: f64 = 14.0;
const CHEVRON_W: f64 = 10.0;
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
    /// Concentric accent-colored pill chip (matches selected candidate #1 in `PreeditPopup`).
    Pill {
        text: String,
        accent: AccentKind,
    },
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
    Voice(voice::VoiceCapsule),
    Segments {
        icon: Option<BadgeIcon>,
        accent: AccentKind,
        segments: Vec<CapsuleSegment>,
    },
    Candidates {
        composition: Option<String>,
        candidates: Vec<Candidate>,
        selected_index: usize,
        page_label: Option<String>,
        show_page_keys: bool,
        /// Render as a 3×3 nine-grid (`九宫格`) for the post-replace `Tab` picker.
        grid: bool,
    },
    /// The same payload drives the compact preview and the expanded picker.
    PinyinBadge {
        badge: zeta_core::PinyinBadge,
        candidates: Vec<Candidate>,
        selected_index: usize,
    },
}

impl PopupContent {
    pub fn badge(badge: zeta_core::PinyinBadge) -> Self {
        Self::PinyinBadge {
            badge,
            candidates: Vec::new(),
            selected_index: 0,
        }
    }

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
                icon: Some(BadgeIcon::Semantic),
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
                icon: Some(BadgeIcon::Check),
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
                icon: Some(BadgeIcon::Check),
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
                icon: Some(BadgeIcon::Privacy),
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

        // 4. Stream post-replace hint:
        //    - Engine format: "{chosen} (Tab→{next} · Alt+BS撤回)"
        //    - Legacy format: "已替换 → 严重 · Tab 换词(严肃) · Alt+BS 撤销"
        //    - Undo-flip format: "已切换 → hello"
        let body = trimmed
            .strip_prefix("已替换 → ")
            .or_else(|| trimmed.strip_prefix("已替换 -> "))
            .or_else(|| trimmed.strip_prefix("已切换 → "))
            .or_else(|| trimmed.strip_prefix("已切换 -> "))
            .unwrap_or(trimmed);

        let (chosen_str, trailing_parts): (&str, Vec<&str>) =
            if let (main, Some(inner)) = split_trailing_parens(body) {
                if inner.contains("Tab") || inner.contains("Alt+BS") || inner.contains("撤") {
                    (main, inner.split(" · ").map(str::trim).collect())
                } else {
                    let parts: Vec<&str> = body.split(" · ").map(str::trim).collect();
                    let first = parts.first().copied().unwrap_or("");
                    (first, parts.into_iter().skip(1).collect())
                }
            } else {
                let parts: Vec<&str> = body.split(" · ").map(str::trim).collect();
                let first = parts.first().copied().unwrap_or("");
                (first, parts.into_iter().skip(1).collect())
            };

        let mut segments = Vec::new();
        if !chosen_str.is_empty() {
            segments.push(if is_semantic_suggestion {
                CapsuleSegment::Text {
                    text: chosen_str.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }
            } else {
                CapsuleSegment::Pill {
                    text: chosen_str.to_string(),
                    accent: AccentKind::Normal,
                }
            });
        }

        let mut alt_cand: Option<String> = None;
        let mut has_tab = false;
        let mut has_undo = false;
        for part in trailing_parts {
            if let Some(after_tab) = part
                .strip_prefix("Tab→")
                .or_else(|| part.strip_prefix("Tab->"))
            {
                has_tab = true;
                let cand = after_tab.trim();
                if !cand.is_empty() {
                    alt_cand = Some(cand.to_string());
                }
            } else if part.contains("Tab") {
                has_tab = true;
                if let Some(start) = part.find('(') {
                    if let Some(end) = part.rfind(')') {
                        if end > start + 1 {
                            alt_cand = Some(part[start + 1..end].trim().to_string());
                        }
                    }
                }
            } else if part.contains("Alt+BS") || part.contains("撤销") || part.contains("撤回") {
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
                Some(BadgeIcon::Semantic)
            } else {
                None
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
    let trimmed = s.trim();
    if !trimmed.ends_with(')') {
        return (trimmed, None);
    }
    let mut depth = 0usize;
    let mut open_idx = None;
    for (idx, ch) in trimmed.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    open_idx = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    if let Some(open) = open_idx {
        if open < trimmed.len() - 1 {
            let main = trimmed[..open].trim();
            let inner = trimmed[open + 1..trimmed.len() - 1].trim();
            return (main, Some(inner));
        }
    }
    (trimmed, None)
}

fn visible_segments<'a>(
    segments: &'a [CapsuleSegment],
    show_shortcut_hints: bool,
) -> Vec<&'a CapsuleSegment> {
    if show_shortcut_hints {
        let mut out: Vec<&'a CapsuleSegment> = Vec::with_capacity(segments.len());
        for seg in segments {
            // Skip a redundant hairline divider directly after a full-bleed tinted pill;
            // the tinted-to-untinted seam already forms a crisp edge.
            if matches!(seg, CapsuleSegment::Divider)
                && matches!(out.last(), Some(CapsuleSegment::Pill { .. }))
            {
                continue;
            }
            out.push(seg);
        }
        out
    } else {
        segments
            .iter()
            .filter(|s| !matches!(s, CapsuleSegment::Keycap(_) | CapsuleSegment::Divider))
            .collect()
    }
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
/// 1:1 macOS Native Pinyin IME floating panel with exact fractional-scale Cairo + Pango.
pub struct PopupRenderer {
    theme_path: Option<PathBuf>,
    last_theme_mtime: Option<SystemTime>,
    pub theme: ThemeConfig,
    surface: Option<WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    buffer: Option<WlBuffer>,
    last_logical_size: (i32, i32),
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
            last_logical_size: (0, 0),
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

    pub fn is_pinyin_badge(&self) -> bool {
        self.visible && matches!(self.last_content, Some(PopupContent::PinyinBadge { .. }))
    }

    pub fn hide(&mut self) {
        self.hide_deadline = None;
        self.last_content = None;
        // Explicitly unmap and damage the surface BEFORE destroying objects so Hyprland
        // always clears the compositor damage region cleanly (zero ghosting / 残影).
        if let Some(ref surf) = self.surface {
            surf.attach(None, 0, 0);
            surf.damage(0, 0, i32::MAX, i32::MAX);
            surf.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surf.commit();
        }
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
        self.last_logical_size = (0, 0);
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
            PopupContent::Candidates { .. }
            | PopupContent::PinyinBadge { .. }
            | PopupContent::Voice(_) => {
                self.hide_deadline = None;
            }
        }

        let use_viewport = viewporter.is_some();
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

        // Only recreate the surface on shrink when drop shadow is enabled (prevents stale shadow
        // ghost pixels on Hyprland while avoiding unnecessary Niri surface remaps on flat badges).
        if self.visible
            && self.theme.shadow
            && (width_logical < self.last_logical_size.0
                || height_logical < self.last_logical_size.1)
        {
            let saved_deadline = self.hide_deadline;
            self.hide();
            self.hide_deadline = saved_deadline;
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
            // Full surface + buffer damage guarantees zero stale edge pixels when resizing
            surf.damage(0, 0, i32::MAX, i32::MAX);
            surf.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surf.commit();
        }
        if let Some(old) = self.buffer.replace(new_buf) {
            old.destroy();
        }
        self.last_logical_size = (width_logical, height_logical);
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

// Index digits are smaller than the Han characters. Align their visible
// ink with the middle of the selection pill, regardless of font ascenders.
fn draw_optically_centered(cr: &Context, layout: &pango::Layout, x: f64, cy: f64) {
    let ink = layout.pixel_extents().0;
    cr.move_to(
        x - ink.x() as f64,
        cy - ink.y() as f64 - ink.height() as f64 / 2.0,
    );
    pangocairo::functions::show_layout(cr, layout);
}

/// Draws an SF-Symbol-inspired crisp vector icon inside a uniform `20x20` optical squircle slot.
fn draw_icon_badge(cr: &Context, x: f64, center_y: f64, icon: BadgeIcon, color: Rgba, light: bool) {
    let top = center_y - ICON_BOX / 2.0;
    draw_rounded_rect(cr, x, top, ICON_BOX, ICON_BOX, 5.5);
    set_rgba(cr, with_alpha(color, if light { 0.13 } else { 0.18 }));
    cr.fill().ok();

    let cx = x + ICON_BOX / 2.0;
    let cy = center_y;
    set_rgba(cr, color);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    match icon {
        BadgeIcon::Candidates => {
            let half = 4.0;
            cr.new_path();
            cr.move_to(cx - half, cy - half + 0.3);
            cr.line_to(cx + half, cy - half + 0.3);
            cr.line_to(cx - half, cy + half - 0.3);
            cr.line_to(cx + half, cy + half - 0.3);
            cr.set_line_width(1.6);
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
            cr.new_path();
            cr.move_to(cx - 4.0, cy + 0.3);
            cr.line_to(cx - 1.2, cy + 3.2);
            cr.line_to(cx + 4.4, cy - 3.0);
            cr.set_line_width(1.75);
            cr.stroke().ok();
        }
        BadgeIcon::Privacy => {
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

/// Draws a subtle macOS-style pagination chevron (`‹` or `›`) centered vertically on `center_y`.
fn draw_page_chevron(cr: &Context, x: f64, center_y: f64, right: bool, color: Rgba) {
    let cx = x + CHEVRON_W / 2.0;
    let dx = if right { 1.8 } else { -1.8 };
    set_rgba(cr, color);
    cr.set_line_width(1.3);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    cr.new_path();
    cr.move_to(cx - dx, center_y - 3.1);
    cr.line_to(cx + dx, center_y);
    cr.line_to(cx - dx, center_y + 3.1);
    cr.stroke().ok();
}

/// Parses `"1/3"` into `(current_page, total_pages)` for pagination indicators.
fn parse_page_fraction(label: Option<&str>) -> (usize, usize) {
    let Some(s) = label else {
        return (1, 1);
    };
    if let Some((a, b)) = s.split_once('/') {
        let cur = a.trim().parse::<usize>().unwrap_or(1);
        let tot = b.trim().parse::<usize>().unwrap_or(1);
        return (cur, tot.max(1));
    }
    (1, 1)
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

    set_rgba(cr, with_alpha(theme.text_rgba(), 0.85));
    cr.move_to(x + (kw - tw as f64) / 2.0, center_y - th as f64 / 2.0 - 0.4);
    pangocairo::functions::show_layout(cr, &lay);
    kw
}

/// Draws the 1:1 macOS Native IME panel: clean luminous surface, soft floating shadow, hairline border.
fn draw_macos_panel(
    cr: &Context,
    px: f64,
    py: f64,
    pw: f64,
    ph: f64,
    theme: &ThemeConfig,
    content: &PopupContent,
) -> Result<()> {
    let accent = match content {
        PopupContent::Segments { accent, .. } => *accent,
        _ => AccentKind::Normal,
    };
    let voice = matches!(content, PopupContent::Voice(_));
    let radius = if voice { ph / 2.0 } else { theme.border_radius.clamp(0.0, 20.0) };
    let bg = theme.bg_rgba();
    let light = is_light_bg(bg);

    // 1. Soft macOS NSPanel ambient + drop shadow (optional via `theme.shadow`)
    if theme.shadow {
        for (spread, dy, alpha) in [
            (5.5, 4.5, if light { 0.035 } else { 0.12 }),
            (3.0, 2.5, if light { 0.055 } else { 0.18 }),
            (1.0, 1.0, if light { 0.075 } else { 0.24 }),
        ] {
            draw_rounded_rect(
                cr,
                px - spread,
                py - spread * 0.4 + dy,
                pw + spread * 2.0,
                ph + spread * 1.4,
                radius + spread * 0.65,
            );
            cr.set_source_rgba(0.0, 0.0, 0.0, if voice { alpha * 0.5 } else { alpha });
            cr.fill()?;
        }
    }

    // 2. Main clean macOS panel fill
    draw_rounded_rect(cr, px, py, pw, ph, radius);
    set_rgba(cr, bg);
    cr.fill()?;

    // 3. Delicate outer hairline border (subtle light-gray in macOS light; soft rim in dark)
    let bw = theme.border_width.clamp(0.75, 1.25);
    let border_col = match accent {
        AccentKind::Semantic => with_alpha(theme.semantic_rgba(), 0.50),
        AccentKind::Privacy => with_alpha(theme.privacy_rgba(), 0.50),
        AccentKind::Normal => theme.border_rgba(),
    };
    draw_rounded_rect(
        cr,
        px + 0.5,
        py + 0.5,
        pw - 1.0,
        ph - 1.0,
        (radius - 0.5).max(0.0),
    );
    set_rgba(cr, border_col);
    cr.set_line_width(bw);
    cr.stroke()?;

    Ok(())
}

fn apply_render_context(cr: &Context, scale_f: f64) -> Result<()> {
    let mut fopts = FontOptions::new()?;
    fopts.set_antialias(Antialias::Gray);
    fopts.set_hint_style(HintStyle::Slight);
    fopts.set_hint_metrics(HintMetrics::On);
    cr.set_font_options(&fopts);
    cr.scale(scale_f, scale_f);
    Ok(())
}

/// Renders the 1:1 macOS Native Pinyin IME floating panel into premultiplied ARGB8888 pixels
/// at exact fractional Wayland scale (`scale_120 / 120.0`, e.g. `160/120 = 1.333x`).
pub fn render_capsule_argb(
    theme: &ThemeConfig,
    content: &PopupContent,
    scale_120: u32,
) -> Result<(i32, i32, i32, i32, Vec<u8>)> {
    let scale_f = (scale_120 as f64 / 120.0).clamp(1.0, 4.0);
    let scratch = ImageSurface::create(Format::ARgb32, 1, 1)?;
    let mcr = Context::new(&scratch)?;
    // Use the exact same FontOptions and fractional scale matrix for measuring and drawing
    // so PangoCairo glyph advances match 1:1 at every fractional scale (e.g. 1.25x, 1.333x).
    apply_render_context(&mcr, scale_f)?;

    // Shared typographic reference metrics (single mathematical baseline for CJK, Latin & digits)
    let ref_lay = make_layout(
        &mcr,
        &theme.font_family,
        theme.font_size,
        pango::Weight::Normal,
        "欢迎Ag",
    );
    let ref_h = ref_lay.pixel_size().1 as f64;
    let ref_baseline = ref_lay.baseline() as f64 / pango::SCALE as f64;

    // Exact 1:1 macOS concentric ratios:
    // outer radius R_outer = theme.border_radius (default 11px), uniform inset = 4px -> inner pill R_inner = 7px!
    // Smaller custom radii scale smoothly down to 0px instead of being clamped to 8px.
    let inset = theme.padding_y.clamp(3.5, 6.0);
    let outer_radius = theme.border_radius.clamp(0.0, 20.0);
    let inner_radius = if outer_radius <= 0.0 {
        0.0
    } else {
        (outer_radius - inset).max((outer_radius * 0.5).min(5.0))
    };

    // Exact macOS pill height (~28px inside ~36px outer bar -> 28/36 = 0.78 ratio!)
    let pill_h = (ref_h + 6.0).max(28.0).round();
    let seg_gap = theme.item_gap.clamp(5.0, 12.0);
    let cell_pad_x = 9.0;
    let cell_num_gap = 5.0;
    let cell_gap = 3.0;
    let gutter = inset + cell_pad_x;

    // Measure once and draw the same layouts. A common number slot keeps
    // the text column aligned even when the font has proportional digits.
    let mut cells = Vec::new();
    let mut heading = None;
    let mut heading_page = None;
    let mut index_w = 0.0_f64;
    let mut cols = 1;
    let mut min_col_w = 64.0;
    if let PopupContent::Candidates {
        composition,
        candidates,
        page_label,
        grid,
        ..
    } = content
    {
        let layout = |text: &str, size| {
            make_layout(&mcr, &theme.font_family, size, pango::Weight::Normal, text)
        };
        cols = candidates.len().clamp(1, 3);
        for (i, c) in candidates.iter().enumerate() {
            let number = layout(&(i + 1).to_string(), theme.badge_font_size);
            index_w = index_w.max(number.pixel_size().0 as f64);
            cells.push((number, layout(&c.text, theme.font_size)));
        }
        if let Some(text) = composition {
            heading = Some(layout(text, theme.font_size));
            let (_, pages) = parse_page_fraction(page_label.as_deref());
            if pages > 1 {
                heading_page = page_label.as_ref().map(|label| {
                    let page = layout(label, theme.badge_font_size);
                    let digits = "8".repeat(pages.to_string().len());
                    let reference = layout(&format!("{digits}/{digits}"), theme.badge_font_size);
                    let width = reference.pixel_size().0.max(page.pixel_size().0) as f64;
                    (page, width)
                });
                if *grid {
                    // The last page may have only one or two entries. Keep
                    // their positions instead of stretching them across the row.
                    cols = 3;
                    min_col_w = (2.0 * gutter
                        + index_w
                        + cell_num_gap
                        + layout("汉汉汉", theme.font_size).pixel_size().0 as f64)
                        .ceil();
                }
            }
        }
    }
    let cell_width = |text: &pango::Layout, pad: f64| {
        pad * 2.0 + index_w + cell_num_gap + text.pixel_size().0 as f64
    };

    let (panel_w, panel_h) = match content {
        PopupContent::Voice(voice) => voice.measure(&mcr, theme),
        PopupContent::Hidden => {
            return Ok((1, 1, 1, 1, vec![0; 4]));
        }
        PopupContent::Segments { icon, segments, .. } => {
            let visible = visible_segments(segments, theme.show_shortcut_hints);
            let starts_with_pill =
                icon.is_none() && matches!(visible.first(), Some(CapsuleSegment::Pill { .. }));
            let ends_with_pill = matches!(visible.last(), Some(CapsuleSegment::Pill { .. }));
            let split_pad_x = 11.0;
            let left_pad = if starts_with_pill { 0.0 } else { inset + 5.0 };
            let right_pad = if starts_with_pill {
                if ends_with_pill { 0.0 } else { split_pad_x }
            } else {
                inset + 5.0
            };
            let mut inner_w = 0.0;
            let mut has_prev = false;
            let mut prev_was_pill = false;
            if icon.is_some() {
                inner_w += ICON_BOX;
                has_prev = true;
            }
            for seg in &visible {
                if has_prev {
                    inner_w += if prev_was_pill { split_pad_x } else { seg_gap };
                }
                has_prev = true;
                prev_was_pill = matches!(seg, CapsuleSegment::Pill { .. });
                match seg {
                    CapsuleSegment::Pill { text, .. } => {
                        let lay = make_layout(
                            &mcr,
                            &theme.font_family,
                            theme.font_size,
                            pango::Weight::Medium,
                            text,
                        );
                        inner_w += split_pad_x * 2.0 + lay.pixel_size().0 as f64;
                    }
                    CapsuleSegment::Text { text, bold, .. } => {
                        let w_wt = if *bold {
                            pango::Weight::Medium
                        } else {
                            pango::Weight::Normal
                        };
                        let lay =
                            make_layout(&mcr, &theme.font_family, theme.font_size, w_wt, text);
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
            let min_w = inset * 2.0 + pill_h;
            let pw = (left_pad + inner_w + right_pad).clamp(min_w, 2400.0).ceil();
            let ph = (inset * 2.0 + pill_h).ceil();
            (pw, ph)
        }
        PopupContent::Candidates {
            candidates,
            page_label,
            show_page_keys,
            grid,
            ..
        } => {
            if *grid {
                // 3×3 nine-grid (`九宫格`) for StreamReplace Tab candidate picker
                let rows = candidates.len().div_ceil(cols).max(1);
                let row_h = (ref_h + 10.0).max(32.0).round();
                let col_w = cells
                    .iter()
                    .map(|(_, text)| cell_width(text, gutter))
                    .fold(min_col_w, f64::max)
                    .ceil();
                let pw = (col_w * cols as f64).clamp(96.0, 2400.0).ceil();
                let ph = (row_h * rows as f64).ceil();
                (pw, ph)
            } else {
                // 1:1 macOS Native Horizontal Candidate Bar:
                // Starts directly at `inset` (4px) so candidate #1's blue pill nests concentrically!
                let mut inner_w = cells
                    .iter()
                    .map(|(_, text)| cell_width(text, cell_pad_x))
                    .sum::<f64>()
                    + cell_gap * cells.len().saturating_sub(1) as f64;
                // Only render the functional multi-page indicator (`‹ 1/3 ›`) when there are >1 pages;
                // on single-page bars keep clean symmetric concentric inset with zero dead icons.
                let (_, total_pages) = parse_page_fraction(page_label.as_deref());
                let show_pager = heading_page.is_none() && (*show_page_keys || total_pages > 1);
                if show_pager {
                    let lbl = page_label.as_deref().unwrap_or("1/2");
                    let p_lay = make_layout(
                        &mcr,
                        &theme.font_family,
                        theme.badge_font_size,
                        pango::Weight::Normal,
                        lbl,
                    );
                    let pager_lead = if candidates.is_empty() { 0.0 } else { 5.0 };
                    inner_w += pager_lead
                        + DIVIDER_W
                        + 5.0
                        + CHEVRON_W
                        + 2.0
                        + p_lay.pixel_size().0 as f64
                        + 2.0
                        + CHEVRON_W
                        + 4.0;
                }
                let pw = (inset * 2.0 + inner_w).clamp(90.0, 2400.0).ceil();
                let ph = (inset * 2.0 + pill_h).ceil();
                (pw, ph)
            }
        }
        PopupContent::PinyinBadge {
            badge:
                zeta_core::PinyinBadge {
                    raw,
                    highlight_start,
                    highlight_end,
                    preview,
                },
            candidates,
            ..
        } => {
            let (prefix, pinyin_span, suffix) =
                split_pinyin_spans(raw, *highlight_start, *highlight_end);
            let is_mixed = !prefix.is_empty() || !suffix.is_empty();
            let badge_font_size = (theme.font_size * 0.92).clamp(11.0, 22.0);
            let badge_num_size = (theme.badge_font_size * 0.92).clamp(9.5, 18.0);
            let badge_h = (ref_h + 6.0).max(26.0).round();
            let pad_lr = 10.0;
            let inner_chip_pad = 6.0;
            let preview_gap = 8.0;

            let mut w = pad_lr * 2.0;
            if !prefix.is_empty() {
                let lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    badge_font_size,
                    pango::Weight::Normal,
                    prefix,
                );
                w += lay.pixel_size().0 as f64 + 3.0;
            }
            if !pinyin_span.is_empty() {
                let lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    badge_font_size,
                    pango::Weight::Bold,
                    pinyin_span,
                );
                w += lay.pixel_size().0 as f64;
                if is_mixed {
                    w += inner_chip_pad * 2.0;
                }
            }
            if !suffix.is_empty() {
                let lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    badge_font_size,
                    pango::Weight::Normal,
                    suffix,
                );
                w += 3.0 + lay.pixel_size().0 as f64;
            }

            if !candidates.is_empty() {
                w += preview_gap + 1.0 + preview_gap;
                let cand_pad_x = 7.0;
                let cand_num_gap = 3.5;
                let cand_gap = 3.0;
                for (idx, c) in candidates.iter().enumerate() {
                    let num_str = format!("{}", idx + 1);
                    let num_lay = make_layout(
                        &mcr,
                        &theme.font_family,
                        badge_num_size,
                        pango::Weight::Normal,
                        &num_str,
                    );
                    let txt_lay = make_layout(
                        &mcr,
                        &theme.font_family,
                        badge_font_size,
                        pango::Weight::Normal,
                        &c.text,
                    );
                    if idx > 0 {
                        w += cand_gap;
                    }
                    w += cand_pad_x * 2.0
                        + num_lay.pixel_size().0 as f64
                        + cand_num_gap
                        + txt_lay.pixel_size().0 as f64;
                }
            } else if !preview.is_empty() && preview != raw {
                let lay = make_layout(
                    &mcr,
                    &theme.font_family,
                    badge_font_size,
                    pango::Weight::Normal,
                    preview,
                );
                w += preview_gap + 1.0 + preview_gap + lay.pixel_size().0 as f64;
            }
            (w.clamp(36.0, 2400.0).ceil(), badge_h)
        }
    };

    let has_floating_dots = heading_page.is_none()
        && matches!(
            content,
            PopupContent::Candidates {
                page_label,
                show_page_keys,
                grid: true,
                ..
            } if *show_page_keys || parse_page_fraction(page_label.as_deref()).1 > 1
        );
    let (pad_x, pad_top, base_pad_bottom) = if theme.shadow {
        (SHADOW_PAD_X, SHADOW_PAD_TOP, SHADOW_PAD_BOTTOM)
    } else {
        (FLAT_PAD, FLAT_PAD, FLAT_PAD)
    };
    let pad_bottom = if has_floating_dots {
        if theme.shadow {
            base_pad_bottom.max(17.0)
        } else {
            base_pad_bottom.max(13.0)
        }
    } else {
        base_pad_bottom
    };
    // Manual composition is local to this popup. Keep the editor unchanged
    // while moving through words, characters and pages.
    let heading_h = if heading.is_some() {
        (ref_h + 9.0).ceil()
    } else {
        0.0
    };
    let panel_w = heading.as_ref().map_or(panel_w, |lay| {
        // Reserve both digits even on page one, so crossing 9 -> 10
        // cannot change the width of the panel.
        let page_space = heading_page
            .as_ref()
            .map_or(0.0, |(_, width)| width + 2.0 * CHEVRON_W + 24.0);
        panel_w.max((lay.pixel_size().0 as f64 + 2.0 * gutter + page_space).ceil())
    });
    let logical_w = (panel_w + pad_x * 2.0).ceil() as i32;
    let logical_h = (panel_h + heading_h + pad_top + pad_bottom).ceil() as i32;

    // Render crisp 1:1 physical-pixel ARGB8888 surface at exact fractional scale
    let phys_w = ((logical_w as f64) * scale_f).ceil().max(1.0) as i32;
    let phys_h = ((logical_h as f64) * scale_f).ceil().max(1.0) as i32;
    let mut surface = ImageSurface::create(Format::ARgb32, phys_w, phys_h)?;
    {
        let cr = Context::new(&surface)?;
        apply_render_context(&cr, scale_f)?;

        cr.set_operator(cairo::Operator::Clear);
        cr.paint()?;
        cr.set_operator(cairo::Operator::Over);

        let px = pad_x;
        let py = pad_top;
        let light = is_light_bg(theme.bg_rgba());

        if !matches!(content, PopupContent::PinyinBadge { .. }) {
            draw_macos_panel(&cr, px, py, panel_w, panel_h + heading_h, theme, content)?;
        }
        if let Some(lay) = heading {
            let cy = py + heading_h / 2.0;
            set_rgba(&cr, theme.text_rgba());
            draw_optically_centered(&cr, &lay, px + gutter, cy);
            if let Some((page, width)) = &heading_page {
                let x = px + panel_w - gutter - CHEVRON_W;
                let left = x - 4.0 - width;
                let label_x = left + (width - page.pixel_extents().0.width() as f64) / 2.0;
                let color = theme.muted_rgba();
                draw_page_chevron(&cr, left - CHEVRON_W - 4.0, cy, false, color);
                set_rgba(&cr, color);
                draw_optically_centered(&cr, page, label_x, cy);
                draw_page_chevron(&cr, x, cy, true, color);
            }
            set_rgba(&cr, with_alpha(theme.muted_rgba(), 0.24));
            cr.rectangle(px + 1.0, py + heading_h - 1.0, panel_w - 2.0, 1.0);
            cr.fill()?;
        }
        let py = py + heading_h;

        let row_cy = py + panel_h / 2.0;
        // Optical CJK + Latin shared baseline centered inside `pill_h`
        let baseline_y = row_cy - ref_h / 2.0 + ref_baseline - 0.8;

        match content {
            PopupContent::Hidden => {}
            PopupContent::Voice(voice) => voice.draw(&cr, theme, px, panel_w, row_cy)?,
            PopupContent::PinyinBadge {
                badge:
                    zeta_core::PinyinBadge {
                        raw,
                        highlight_start,
                        highlight_end,
                        preview,
                    },
                candidates,
                selected_index,
            } => {
                // Strictly pure black (#000000) and pure white (#ffffff) two-color monochrome box!
                // Light theme -> pure white box with pure black ink; dark theme -> pure black box with pure white ink.
                let (bg_c, fg_c) = if light {
                    ((1.0, 1.0, 1.0), (0.0, 0.0, 0.0))
                } else {
                    ((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))
                };
                let (prefix, pinyin_span, suffix) =
                    split_pinyin_spans(raw, *highlight_start, *highlight_end);
                let is_mixed = !prefix.is_empty() || !suffix.is_empty();
                let badge_font_size = (theme.font_size * 0.92).clamp(11.0, 22.0);
                let badge_num_size = (theme.badge_font_size * 0.92).clamp(9.5, 18.0);
                let badge_ref = make_layout(
                    &cr,
                    &theme.font_family,
                    badge_font_size,
                    pango::Weight::Normal,
                    "欢迎Ag",
                );
                let badge_ref_h = badge_ref.pixel_size().1 as f64;
                let badge_ref_base = badge_ref.baseline() as f64 / pango::SCALE as f64;
                let badge_baseline_y = row_cy - badge_ref_h / 2.0 + badge_ref_base - 0.6;
                let badge_radius = outer_radius.min(8.0);

                if theme.shadow {
                    draw_rounded_rect(&cr, px, py + 2.0, panel_w, panel_h, badge_radius);
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
                    cr.fill()?;
                }

                draw_rounded_rect(&cr, px, py, panel_w, panel_h, badge_radius);
                cr.set_source_rgba(bg_c.0, bg_c.1, bg_c.2, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.25);
                cr.set_line_width(1.0);
                cr.stroke()?;

                let mut x = px + 10.0;
                let inner_chip_pad = 6.0;
                let preview_gap = 8.0;

                if !prefix.is_empty() {
                    let lay = make_layout(
                        &cr,
                        &theme.font_family,
                        badge_font_size,
                        pango::Weight::Normal,
                        prefix,
                    );
                    cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 1.0);
                    draw_text_on_baseline(&cr, &lay, x, badge_baseline_y);
                    x += lay.pixel_size().0 as f64 + 3.0;
                }

                if !pinyin_span.is_empty() {
                    let lay = make_layout(
                        &cr,
                        &theme.font_family,
                        badge_font_size,
                        pango::Weight::Bold,
                        pinyin_span,
                    );
                    let tw = lay.pixel_size().0 as f64;
                    if is_mixed {
                        let chip_w = tw + inner_chip_pad * 2.0;
                        let chip_h = (panel_h - 6.0).max(16.0);
                        let chip_y = py + (panel_h - chip_h) / 2.0;
                        let chip_r = (badge_radius - 2.0).max(2.0);
                        draw_rounded_rect(&cr, x, chip_y, chip_w, chip_h, chip_r);
                        cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 1.0);
                        cr.fill()?;
                        cr.set_source_rgba(bg_c.0, bg_c.1, bg_c.2, 1.0);
                        draw_text_on_baseline(&cr, &lay, x + inner_chip_pad, badge_baseline_y);
                        x += chip_w;
                    } else {
                        cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 1.0);
                        draw_text_on_baseline(&cr, &lay, x, badge_baseline_y);
                        x += tw;
                    }
                }

                if !suffix.is_empty() {
                    x += 3.0;
                    let lay = make_layout(
                        &cr,
                        &theme.font_family,
                        badge_font_size,
                        pango::Weight::Normal,
                        suffix,
                    );
                    cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 1.0);
                    draw_text_on_baseline(&cr, &lay, x, badge_baseline_y);
                    x += lay.pixel_size().0 as f64;
                }

                if !candidates.is_empty() {
                    // Elongated traditional IME candidate bar in identical pure B&W style!
                    x += preview_gap;
                    cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.28);
                    cr.set_line_width(1.0);
                    cr.move_to(x + 0.5, py + 6.0);
                    cr.line_to(x + 0.5, py + panel_h - 6.0);
                    cr.stroke()?;
                    x += 1.0 + preview_gap;

                    let cand_pad_x = 7.0;
                    let cand_num_gap = 3.5;
                    let cand_gap = 3.0;
                    let chip_h = (panel_h - 6.0).max(16.0);
                    let chip_y = py + (panel_h - chip_h) / 2.0;
                    let chip_r = (badge_radius - 2.0).max(2.0);

                    for (idx, c) in candidates.iter().enumerate() {
                        let is_sel = idx == *selected_index;
                        let num_str = format!("{}", idx + 1);
                        let num_lay = make_layout(
                            &cr,
                            &theme.font_family,
                            badge_num_size,
                            pango::Weight::Normal,
                            &num_str,
                        );
                        let txt_lay = make_layout(
                            &cr,
                            &theme.font_family,
                            badge_font_size,
                            if is_sel {
                                pango::Weight::Medium
                            } else {
                                pango::Weight::Normal
                            },
                            &c.text,
                        );
                        let num_w = num_lay.pixel_size().0 as f64;
                        let txt_w = txt_lay.pixel_size().0 as f64;
                        let cell_w = cand_pad_x * 2.0 + num_w + cand_num_gap + txt_w;

                        if is_sel {
                            draw_rounded_rect(&cr, x, chip_y, cell_w, chip_h, chip_r);
                            cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 1.0);
                            cr.fill()?;
                        }

                        let (num_col, txt_col) = if is_sel {
                            (
                                (bg_c.0, bg_c.1, bg_c.2, 0.72),
                                (bg_c.0, bg_c.1, bg_c.2, 1.0),
                            )
                        } else {
                            (
                                (fg_c.0, fg_c.1, fg_c.2, 0.48),
                                (fg_c.0, fg_c.1, fg_c.2, 0.95),
                            )
                        };

                        let inner_x = x + cand_pad_x;
                        cr.set_source_rgba(num_col.0, num_col.1, num_col.2, num_col.3);
                        draw_text_on_baseline(&cr, &num_lay, inner_x, badge_baseline_y);
                        cr.set_source_rgba(txt_col.0, txt_col.1, txt_col.2, txt_col.3);
                        draw_text_on_baseline(
                            &cr,
                            &txt_lay,
                            inner_x + num_w + cand_num_gap,
                            badge_baseline_y,
                        );

                        x += cell_w + cand_gap;
                    }
                } else if !preview.is_empty() && preview != raw {
                    x += preview_gap;
                    cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.28);
                    cr.set_line_width(1.0);
                    cr.move_to(x + 0.5, py + 6.0);
                    cr.line_to(x + 0.5, py + panel_h - 6.0);
                    cr.stroke()?;
                    x += 1.0 + preview_gap;

                    let lay = make_layout(
                        &cr,
                        &theme.font_family,
                        badge_font_size,
                        pango::Weight::Normal,
                        preview,
                    );
                    cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.85);
                    draw_text_on_baseline(&cr, &lay, x, badge_baseline_y);
                }
            }
            PopupContent::Segments {
                icon,
                accent,
                segments,
            } => {
                let visible = visible_segments(segments, theme.show_shortcut_hints);
                let starts_with_pill =
                    icon.is_none() && matches!(visible.first(), Some(CapsuleSegment::Pill { .. }));
                let ends_with_pill = matches!(visible.last(), Some(CapsuleSegment::Pill { .. }));
                let split_pad_x = 11.0;
                let left_pad = if starts_with_pill { 0.0 } else { inset + 5.0 };
                let mut x = px + left_pad;
                let mut has_prev = false;
                let mut prev_was_pill = false;

                if let Some(badge_icon) = icon {
                    draw_icon_badge(
                        &cr,
                        x,
                        row_cy,
                        *badge_icon,
                        accent_rgba(theme, *accent),
                        light,
                    );
                    x += ICON_BOX;
                    has_prev = true;
                }

                for seg in &visible {
                    if has_prev {
                        x += if prev_was_pill { split_pad_x } else { seg_gap };
                    }
                    has_prev = true;
                    prev_was_pill = matches!(seg, CapsuleSegment::Pill { .. });
                    match seg {
                        CapsuleSegment::Pill {
                            text,
                            accent: pill_acc,
                        } => {
                            let lay = make_layout(
                                &cr,
                                &theme.font_family,
                                theme.font_size,
                                pango::Weight::Medium,
                                text,
                            );
                            let tw = lay.pixel_size().0 as f64;
                            let pill_w = split_pad_x * 2.0 + tw;
                            let fill_w = if starts_with_pill && ends_with_pill {
                                panel_w
                            } else {
                                pill_w
                            };
                            let acc = accent_rgba(theme, *pill_acc);
                            let clip_inset = theme.border_width.clamp(0.5, 2.0).max(0.75);
                            cr.save()?;
                            draw_rounded_rect(
                                &cr,
                                px + clip_inset,
                                py + clip_inset,
                                (panel_w - clip_inset * 2.0).max(1.0),
                                (panel_h - clip_inset * 2.0).max(1.0),
                                (outer_radius - clip_inset).max(0.0),
                            );
                            cr.clip();
                            cr.rectangle(x, py, fill_w, panel_h);
                            set_rgba(&cr, with_alpha(acc, if light { 0.14 } else { 0.22 }));
                            cr.fill()?;
                            cr.restore()?;
                            set_rgba(&cr, acc);
                            draw_text_on_baseline(&cr, &lay, x + split_pad_x, baseline_y);
                            x += pill_w;
                        }
                        CapsuleSegment::Text {
                            text,
                            muted,
                            bold,
                            strike,
                            accent: txt_acc,
                        } => {
                            let w_wt = if *bold {
                                pango::Weight::Medium
                            } else {
                                pango::Weight::Normal
                            };
                            let lay =
                                make_layout(&cr, &theme.font_family, theme.font_size, w_wt, text);
                            let tw = lay.pixel_size().0 as f64;
                            let effective_muted =
                                *muted && (theme.show_shortcut_hints || !starts_with_pill);
                            let col = if let Some(acc) = txt_acc {
                                accent_rgba(theme, *acc)
                            } else if effective_muted {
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
                candidates,
                selected_index,
                page_label,
                show_page_keys,
                grid,
                ..
            } => {
                let (cur_page, total_pages) = parse_page_fraction(page_label.as_deref());
                let show_pager = heading_page.is_none() && (*show_page_keys || total_pages > 1);
                if *grid {
                    let rows = candidates.len().div_ceil(cols).max(1);
                    let row_h = (ref_h + 10.0).max(32.0).round();
                    let col_w = panel_w / (cols as f64);
                    let grid_h = row_h * (rows as f64);
                    let clip_inset = theme.border_width.clamp(0.5, 2.0).max(0.75);
                    let cell_inset = 3.0;
                    let cell_radius = if outer_radius <= 0.0 {
                        0.0
                    } else {
                        (outer_radius - cell_inset).clamp(3.0, 6.0)
                    };

                    // Clipped interior: hairline grid dividers + concentric solid accent pill on selected cell
                    cr.save()?;
                    draw_rounded_rect(
                        &cr,
                        px + clip_inset,
                        py + clip_inset,
                        (panel_w - clip_inset * 2.0).max(1.0),
                        (panel_h - clip_inset * 2.0).max(1.0),
                        (outer_radius - clip_inset).max(0.0),
                    );
                    cr.clip();

                    // Crisp 1px interior grid dividers
                    set_rgba(&cr, with_alpha(theme.border_rgba(), 0.45));
                    cr.set_line_width(1.0);
                    for c in 1..cols {
                        let lx = (px + (c as f64) * col_w).round() + 0.5;
                        cr.move_to(lx, py);
                        cr.line_to(lx, py + grid_h);
                        cr.stroke()?;
                    }
                    for r in 1..rows {
                        let ly = (py + (r as f64) * row_h).round() + 0.5;
                        cr.move_to(px, ly);
                        cr.line_to(px + panel_w, ly);
                        cr.stroke()?;
                    }

                    if *selected_index < candidates.len() {
                        let sel_r = *selected_index / cols;
                        let sel_c = *selected_index % cols;
                        let cell_x = px + (sel_c as f64) * col_w;
                        let cell_y = py + (sel_r as f64) * row_h;
                        draw_rounded_rect(
                            &cr,
                            cell_x + cell_inset,
                            cell_y + cell_inset,
                            (col_w - cell_inset * 2.0).max(1.0),
                            (row_h - cell_inset * 2.0).max(1.0),
                            cell_radius,
                        );
                        set_rgba(&cr, theme.accent_rgba());
                        cr.fill()?;
                    }
                    cr.restore()?;

                    // Draw candidate number + word in each grid cell
                    for (idx, (num_lay, txt_lay)) in cells.iter().enumerate() {
                        let selected = idx == *selected_index;
                        let r = idx / cols;
                        let c = idx % cols;
                        let cell_x = px + (c as f64) * col_w;
                        let cell_y = py + (r as f64) * row_h;
                        let cell_cy = cell_y + row_h / 2.0;
                        let cell_baseline_y = cell_cy - ref_h / 2.0 + ref_baseline - 0.8;

                        let num_col = if selected {
                            with_alpha(theme.accent_text_rgba(), 0.88)
                        } else {
                            theme.muted_rgba()
                        };
                        set_rgba(&cr, num_col);
                        draw_optically_centered(&cr, num_lay, cell_x + gutter, cell_cy);

                        let txt_col = if selected {
                            theme.accent_text_rgba()
                        } else {
                            theme.text_rgba()
                        };
                        set_rgba(&cr, txt_col);
                        draw_text_on_baseline(
                            &cr,
                            txt_lay,
                            cell_x + gutter + index_w + cell_num_gap,
                            cell_baseline_y,
                        );
                    }

                    // Floating small round page indicator dots outside below the grid box
                    if show_pager {
                        let dot_cy = py + panel_h + if theme.shadow { 9.5 } else { 7.0 };
                        draw_floating_page_dots(
                            &cr,
                            theme,
                            px,
                            panel_w,
                            dot_cy,
                            cur_page,
                            total_pages,
                            light,
                        )?;
                    }
                } else {
                    // Exact concentric starting x = px + inset (matches top/bottom inset = 4px!)
                    let mut x = px + inset;

                    for (idx, (num_lay, txt_lay)) in cells.iter().enumerate() {
                        let selected = idx == *selected_index;
                        let cell_w = cell_width(txt_lay, cell_pad_x);

                        if selected {
                            draw_rounded_rect(&cr, x, py + inset, cell_w, pill_h, inner_radius);
                            set_rgba(&cr, theme.accent_rgba());
                            cr.fill()?;
                        }

                        let num_col = if selected {
                            with_alpha(theme.accent_text_rgba(), 0.88)
                        } else {
                            theme.muted_rgba()
                        };
                        set_rgba(&cr, num_col);
                        draw_optically_centered(&cr, num_lay, x + cell_pad_x, row_cy);

                        let txt_col = if selected {
                            theme.accent_text_rgba()
                        } else {
                            theme.text_rgba()
                        };
                        set_rgba(&cr, txt_col);
                        draw_text_on_baseline(
                            &cr,
                            txt_lay,
                            x + cell_pad_x + index_w + cell_num_gap,
                            baseline_y,
                        );

                        x += cell_w + cell_gap;
                    }

                    // Functional multi-page indicator (`‹ 1/3 ›`) ONLY when >1 page exists
                    if show_pager {
                        let mut px_cur = if candidates.is_empty() {
                            x
                        } else {
                            x - cell_gap + 5.0
                        };
                        set_rgba(&cr, with_alpha(theme.border_rgba(), 0.90));
                        cr.set_line_width(DIVIDER_W);
                        cr.move_to(px_cur + 0.5, row_cy - 6.5);
                        cr.line_to(px_cur + 0.5, row_cy + 6.5);
                        cr.stroke()?;
                        px_cur += DIVIDER_W + 5.0;

                        let prev_col = with_alpha(
                            theme.muted_rgba(),
                            if cur_page > 1 { 0.95 } else { 0.30 },
                        );
                        let next_col = with_alpha(
                            theme.muted_rgba(),
                            if cur_page < total_pages { 0.95 } else { 0.30 },
                        );
                        draw_page_chevron(&cr, px_cur, row_cy, false, prev_col);
                        px_cur += CHEVRON_W + 2.0;

                        let lbl = page_label.as_deref().unwrap_or("1/2");
                        let p_lay = make_layout(
                            &cr,
                            &theme.font_family,
                            theme.badge_font_size,
                            pango::Weight::Normal,
                            lbl,
                        );
                        set_rgba(&cr, theme.muted_rgba());
                        draw_text_on_baseline(&cr, &p_lay, px_cur, baseline_y);
                        px_cur += p_lay.pixel_size().0 as f64 + 2.0;

                        draw_page_chevron(&cr, px_cur, row_cy, true, next_col);
                        debug_assert!(
                            px_cur + CHEVRON_W <= px + panel_w - inset + 0.5,
                            "pager overflow: right={} > panel_inner_right={}",
                            px_cur + CHEVRON_W,
                            px + panel_w - inset
                        );
                    }
                }
            }
        }
    }

    surface.flush();
    let data = surface.data()?;
    Ok((logical_w, logical_h, phys_w, phys_h, data.to_vec()))
}

fn draw_floating_page_dots(
    cr: &Context,
    theme: &ThemeConfig,
    px: f64,
    panel_w: f64,
    dot_cy: f64,
    cur_page: usize,
    total_pages: usize,
    light: bool,
) -> Result<()> {
    let page_total = total_pages.max(2);
    let dot_count = page_total.clamp(2, 6);
    let active_dot = if page_total <= dot_count {
        cur_page.saturating_sub(1).min(dot_count - 1)
    } else {
        (cur_page.saturating_sub(1) * dot_count / page_total).min(dot_count - 1)
    };
    let dot_step = 9.0;
    let total_dots_span = dot_step * (dot_count.saturating_sub(1) as f64);
    let start_cx = px + (panel_w - total_dots_span) / 2.0;

    for i in 0..dot_count {
        let cx = start_cx + (i as f64) * dot_step;
        let is_active = i == active_dot;
        let r = if is_active { 2.4 } else { 1.9 };
        let col = if is_active {
            theme.accent_rgba()
        } else {
            with_alpha(theme.muted_rgba(), if light { 0.45 } else { 0.50 })
        };
        set_rgba(cr, col);
        cr.new_sub_path();
        cr.arc(cx, dot_cy, r, 0.0, 2.0 * PI);
        cr.fill()?;
    }
    Ok(())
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
                assert_eq!(icon, Some(BadgeIcon::Semantic));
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
        let theme = ThemeConfig::preset("macos-light");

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
                composition: None,
                candidates: vec![
                    Candidate {
                        text: "欢迎你下载体验".into(),
                        raw_input: "huanyingnixiazaitiyan".into(),
                        lang: CandidateLang::Chinese,
                        score: 1.0,
                        source: CandidateSource::Rime,
                        comment: None,
                    },
                    Candidate {
                        text: "欢迎你".into(),
                        raw_input: "huanyingni".into(),
                        lang: CandidateLang::Chinese,
                        score: 0.9,
                        source: CandidateSource::Rime,
                        comment: None,
                    },
                ],
                selected_index: 0,
                page_label: Some("1/3".into()),
                show_page_keys: true,
                grid: false,
            },
            160,
        )
        .unwrap();
        assert!(w2 > 140 && h2 > 28);
        assert_eq!(bytes2.len(), (pw2 * ph2 * 4) as usize);
        assert!(bytes2.iter().any(|&b| b != 0));
    }

    #[test]
    fn pager_never_overflows_panel_at_fractional_scales() {
        let theme = ThemeConfig::preset("macos-light");
        let words = [
            "分页",
            "指示器",
            "右侧",
            "超出",
            "气泡",
            "测试一下",
            "长词组",
            "abc",
            "123",
        ];
        let candidates: Vec<Candidate> = words
            .iter()
            .enumerate()
            .map(|(i, w)| Candidate {
                text: (*w).into(),
                raw_input: "test".into(),
                lang: CandidateLang::Chinese,
                score: 1.0 - (i as f32) * 0.05,
                source: CandidateSource::Rime,
                comment: None,
            })
            .collect();

        for page_label in ["1/3", "12/25"] {
            let content = PopupContent::Candidates {
                composition: None,
                candidates: candidates.clone(),
                selected_index: 0,
                page_label: Some(page_label.into()),
                show_page_keys: true,
                grid: false,
            };
            for scale_120 in [120u32, 150, 160, 180, 240] {
                let (lw, lh, pw, ph, bytes) =
                    render_capsule_argb(&theme, &content, scale_120).unwrap();
                let scale_f = scale_120 as f64 / 120.0;
                // Sample a vertical band strictly outside the panel's right border (in the shadow margin)
                // along the text midline: only soft drop-shadow (alpha <= 50) may exist there,
                // never high-alpha chevron or digit pixels.
                let outside_x = (((lw as f64) - SHADOW_PAD_X + 2.0) * scale_f).ceil() as i32;
                let mid_y = ((lh as f64 / 2.0) * scale_f).round() as i32;
                for y in (mid_y - 6).max(0)..=(mid_y + 6).min(ph - 1) {
                    for x in outside_x.min(pw - 1)..pw {
                        let idx = ((y * pw + x) * 4) as usize;
                        let alpha = bytes[idx + 3];
                        assert!(
                            alpha <= 50,
                            "foreground pixel leaked past panel right edge at scale_120={scale_120} page={page_label} (x={x}/{pw}, y={y}, alpha={alpha})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn flat_theme_disables_shadow_and_supports_small_radius() {
        let mut shadowed = ThemeConfig::preset("tokyo-night");
        shadowed.border_radius = 10.0;
        shadowed.shadow = true;

        let mut flat = shadowed.clone();
        flat.border_radius = 4.0;
        flat.shadow = false;

        let content = PopupContent::Segments {
            icon: None,
            accent: AccentKind::Normal,
            segments: vec![CapsuleSegment::Pill {
                text: "测试".into(),
                accent: AccentKind::Normal,
            }],
        };

        let (sw, sh, _, _, _) = render_capsule_argb(&shadowed, &content, 120).unwrap();
        let (fw, fh, fpw, _, fbytes) = render_capsule_argb(&flat, &content, 120).unwrap();

        // Removing shadow eliminates the extra transparent shadow padding around the panel.
        assert!(fw < sw);
        assert!(fh < sh);
        // Corner pixel (0, 0) in the 1px outer margin remains completely transparent (no drop shadow).
        assert_eq!(fbytes[3], 0);
        let top_right_idx = ((fpw - 1) * 4) as usize;
        assert_eq!(fbytes[top_right_idx + 3], 0);
    }

    #[test]
    fn stream_hint_uses_accent_pill_without_lightning_and_respects_shortcut_toggle() {
        let parsed = PopupContent::from_hint("你好 (Tab→拟好 · Alt+BS撤回)", false);
        match &parsed {
            PopupContent::Segments { icon, segments, .. } => {
                assert_eq!(*icon, None);
                assert!(matches!(
                    segments.first(),
                    Some(CapsuleSegment::Pill { text, .. }) if text == "你好"
                ));
                assert!(
                    segments
                        .iter()
                        .any(|s| matches!(s, CapsuleSegment::Keycap(k) if k == "Tab"))
                );
                assert!(
                    segments
                        .iter()
                        .any(|s| matches!(s, CapsuleSegment::Text { text, .. } if text == "拟好"))
                );
                assert!(
                    segments
                        .iter()
                        .any(|s| matches!(s, CapsuleSegment::Keycap(k) if k == "Alt ⌫"))
                );
            }
            other => panic!("unexpected: {other:?}"),
        }

        let mut with_hints = ThemeConfig::preset("tokyo-night");
        with_hints.show_shortcut_hints = true;
        let mut compact = with_hints.clone();
        compact.show_shortcut_hints = false;

        let (w_full, _, _, _, _) = render_capsule_argb(&with_hints, &parsed, 120).unwrap();
        let (w_compact, _, _, _, _) = render_capsule_argb(&compact, &parsed, 120).unwrap();
        assert!(
            w_compact < w_full,
            "hiding Tab and Alt keycaps should make stream capsule narrower ({w_compact} vs {w_full})"
        );
    }

    #[test]
    fn manual_pages_keep_columns_and_page_numbers_aligned() {
        let mut theme = ThemeConfig::preset("macos-light");
        theme.font_family = "DejaVu Sans".into();
        let render = |grid, label: &str, words: &[&str], scale| {
            let content = PopupContent::Candidates {
                composition: Some("林  yu mo".into()),
                candidates: words
                    .iter()
                    .map(|word| Candidate {
                        text: (*word).into(),
                        raw_input: "yu".into(),
                        lang: CandidateLang::Chinese,
                        score: 1.0,
                        source: CandidateSource::Rime,
                        comment: None,
                    })
                    .collect(),
                selected_index: 0,
                page_label: Some(label.into()),
                show_page_keys: true,
                grid,
            };
            let (w, h, _, _, _) = render_capsule_argb(&theme, &content, scale).unwrap();
            (w, h)
        };
        let chars = ["于", "雨", "与", "玉", "语", "予", "余", "育", "域"];
        for scale in [120, 150, 160, 180, 240] {
            for grid in [false, true] {
                assert_eq!(
                    render(grid, "1/14", &chars, scale),
                    render(grid, "10/14", &chars, scale)
                );
            }
            let first = render(
                true,
                "1/14",
                &["雨墨", "玉墨", "语", "予", "余", "育", "域", "于", "雨"],
                scale,
            );
            assert_eq!(first.0, render(true, "14/14", &["钰", "裕"], scale).0);
        }
    }

    #[test]
    fn renders_nine_grid_picker_for_stream_tab_candidates() {
        let mut theme = ThemeConfig::preset("macos-light");
        theme.shadow = false;
        theme.border_radius = 5.0;

        let candidates: Vec<Candidate> = [
            "你好", "拟好", "泥好", "妮好", "尼好", "逆好", "匿好", "腻好", "nihao",
        ]
        .iter()
        .enumerate()
        .map(|(i, w)| Candidate {
            text: (*w).into(),
            raw_input: "nihao".into(),
            lang: CandidateLang::Chinese,
            score: 1.0 - (i as f32) * 0.05,
            source: CandidateSource::Rime,
            comment: None,
        })
        .collect();

        let grid_content = PopupContent::Candidates {
            composition: None,
            candidates: candidates.clone(),
            selected_index: 4,
            page_label: Some("1/2".into()),
            show_page_keys: true,
            grid: true,
        };
        let row_content = PopupContent::Candidates {
            composition: None,
            candidates,
            selected_index: 4,
            page_label: Some("1/2".into()),
            show_page_keys: true,
            grid: false,
        };

        let (gw, gh, gpw, gph, gbytes) = render_capsule_argb(&theme, &grid_content, 120).unwrap();
        let (rw, rh, _, _, _) = render_capsule_argb(&theme, &row_content, 120).unwrap();

        assert_eq!(gbytes.len(), (gpw * gph * 4) as usize);
        assert!(gbytes.iter().any(|&b| b != 0));
        for (mut content, height) in [(grid_content, gh), (row_content, rh)] {
            if let PopupContent::Candidates { composition, .. } = &mut content {
                *composition = Some("林  yu mo".into());
            }
            let (_, with_heading, _, _, _) = render_capsule_argb(&theme, &content, 120).unwrap();
            assert!(with_heading > height);
        }
        // 3×3 grid is much taller and narrower than a 9-item single-row horizontal bar.
        assert!(gh > rh * 2, "expected 3x3 grid height ({gh}) > 2x row height ({rh})");
        assert!(gw < rw, "expected 3x3 grid width ({gw}) < 9-item horizontal bar width ({rw})");
    }

    #[test]
    #[ignore]
    fn render_macos_popup_gallery() {
        let out_path = std::env::var("ZETA_PREVIEW_PNG")
            .unwrap_or_else(|_| "/tmp/zeta-macos-1to1.ppm".into());
        let scale_120 = 240u32; // 2x retina for razor-sharp visual comparison

        // Exact candidates from user's macOS reference screenshot!
        let ref_cands = vec![
            Candidate {
                text: "欢迎你下载体验".into(),
                raw_input: "huanyingnixiazaitiyan".into(),
                lang: CandidateLang::Chinese,
                score: 1.0,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "欢迎你".into(),
                raw_input: "huanyingni".into(),
                lang: CandidateLang::Chinese,
                score: 0.95,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "欢迎".into(),
                raw_input: "huanying".into(),
                lang: CandidateLang::Chinese,
                score: 0.90,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "幻影".into(),
                raw_input: "huanying".into(),
                lang: CandidateLang::Chinese,
                score: 0.85,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "寰映".into(),
                raw_input: "huanying".into(),
                lang: CandidateLang::Chinese,
                score: 0.80,
                source: CandidateSource::Rime,
                comment: None,
            },
        ];

        let items = vec![
            PopupContent::Candidates {
                composition: None,
                candidates: ref_cands,
                selected_index: 0,
                page_label: Some("1/3".into()),
                show_page_keys: true,
                grid: false,
            },
            PopupContent::from_hint(
                "已替换 → 上传到 Github · Tab 换词(上传到 GitHub) · Alt+BS 撤销",
                false,
            ),
            PopupContent::from_hint("语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)", true),
            PopupContent::from_hint("已修正: 无赶方案 → 无感方案 (Alt+BS撤回)", false),
            PopupContent::Voice(voice::VoiceCapsule::Recording {
                levels: [0, 1, 2, 4, 1, 3, 5, 7, 4, 2, 1, 2, 6, 3, 5, 7, 4, 1, 3, 2, 0],
                seconds: 12,
                remaining: 108,
                local: false,
            }),
            PopupContent::Voice(voice::VoiceCapsule::Waiting { frame: 0, local: true }),
            PopupContent::Voice(voice::VoiceCapsule::Confirm),
            PopupContent::Voice(voice::VoiceCapsule::Retry("识别超时".into())),
        ];

        let canvas_w = 1220;
        let canvas_h = 1930;
        let mut canvas = ImageSurface::create(Format::ARgb32, canvas_w, canvas_h).unwrap();
        {
            let cr = Context::new(&canvas).unwrap();

            // Light white canvas (top half — matching user's exact reference!)
            cr.set_source_rgb(0.985, 0.985, 0.99);
            cr.rectangle(0.0, 0.0, canvas_w as f64, (canvas_h / 2) as f64);
            cr.fill().unwrap();

            // Dark desktop canvas (bottom half — macos-dark variant)
            cr.set_source_rgb(0.09, 0.09, 0.105);
            cr.rectangle(0.0, (canvas_h / 2) as f64, canvas_w as f64, (canvas_h / 2) as f64);
            cr.fill().unwrap();

            for (half_idx, preset) in ["macos-light", "macos-dark"].iter().enumerate() {
                let theme = ThemeConfig::preset(preset);
                let mut y = (half_idx as i32) * (canvas_h / 2) + 28;
                for item in &items {
                    let (_, _, pw, ph, bytes) =
                        render_capsule_argb(&theme, item, scale_120).unwrap();
                    let img =
                        ImageSurface::create_for_data(bytes, Format::ARgb32, pw, ph, pw * 4)
                            .unwrap();
                    cr.set_source_surface(&img, 40.0, y as f64).unwrap();
                    cr.paint().unwrap();
                    y += ph + 6;
                }
            }
        }
        canvas.flush();
        let data = canvas.data().unwrap();
        let mut out = Vec::with_capacity((canvas_w * canvas_h * 3 + 32) as usize);
        let header = format!("P6\n{canvas_w} {canvas_h}\n255\n");
        out.extend_from_slice(header.as_bytes());
        for px in data.chunks_exact(4) {
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
        }
        std::fs::write(&out_path, &out).unwrap();
    }

    #[test]
    fn renders_pure_black_and_white_stream_badge() {
        let badge = PopupContent::PinyinBadge {
            badge: zeta_core::PinyinBadge {
                raw: "nihao".into(),
                highlight_start: 0,
                highlight_end: 5,
                preview: "你好".into(),
            },
            candidates: Vec::new(),
            selected_index: 0,
        };

        let mut light_theme = ThemeConfig::preset("macos-light");
        light_theme.shadow = false;
        let (w_compact, _, pw1, ph1, bytes1) =
            render_capsule_argb(&light_theme, &badge, 120).unwrap();
        let px1 = ((ph1 / 2) * pw1 + 4) as usize * 4;
        assert_eq!(
            (bytes1[px1], bytes1[px1 + 1], bytes1[px1 + 2]),
            (255, 255, 255)
        );

        let mut dark_theme = ThemeConfig::preset("macos-dark");
        dark_theme.shadow = false;
        let (_, _, pw2, ph2, bytes2) = render_capsule_argb(&dark_theme, &badge, 120).unwrap();
        let px2 = ((ph2 / 2) * pw2 + 4) as usize * 4;
        assert_eq!((bytes2[px2], bytes2[px2 + 1], bytes2[px2 + 2]), (0, 0, 0));

        // Expanded B&W badge elongates horizontally while keeping identical height & monochrome style
        let expanded = PopupContent::PinyinBadge {
            badge: zeta_core::PinyinBadge {
                raw: "nihao".into(),
                highlight_start: 0,
                highlight_end: 5,
                preview: "你好".into(),
            },
            candidates: vec![
                Candidate {
                    text: "你好".into(),
                    raw_input: "nihao".into(),
                    lang: zeta_core::CandidateLang::Chinese,
                    score: 1.0,
                    source: zeta_core::CandidateSource::Rime,
                    comment: None,
                },
                Candidate {
                    text: "拟好".into(),
                    raw_input: "nihao".into(),
                    lang: zeta_core::CandidateLang::Chinese,
                    score: 0.9,
                    source: zeta_core::CandidateSource::Rime,
                    comment: None,
                },
                Candidate {
                    text: "你号".into(),
                    raw_input: "nihao".into(),
                    lang: zeta_core::CandidateLang::Chinese,
                    score: 0.8,
                    source: zeta_core::CandidateSource::Rime,
                    comment: None,
                },
            ],
            selected_index: 2,
        };
        let (w_expanded, h_expanded, width, height, pixels) =
            render_capsule_argb(&light_theme, &expanded, 120).unwrap();
        assert!(w_expanded > w_compact + 60);
        assert_eq!(h_expanded, ph1);
        // The last selected chip ends at the normal right inset, with no pager gutter.
        let edge = ((height / 2) * width + width - 14) as usize * 4;
        assert_eq!(&pixels[edge..edge + 4], &[0, 0, 0, 255]);
    }
}

fn split_pinyin_spans(raw: &str, start: usize, end: usize) -> (&str, &str, &str) {
    let mut s = start.min(raw.len());
    while s > 0 && !raw.is_char_boundary(s) {
        s -= 1;
    }
    let mut e = end.clamp(s, raw.len());
    while e < raw.len() && !raw.is_char_boundary(e) {
        e += 1;
    }
    if s == e {
        return ("", raw, "");
    }
    (&raw[..s], &raw[s..e], &raw[e..])
}
