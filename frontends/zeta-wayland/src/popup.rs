use std::f64::consts::PI;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use cairo::{Context, Format, ImageSurface};
use pango::FontDescription;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_shm::{Format as ShmFormat, WlShm};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_v2::ZwpInputMethodV2;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2;
use zeta_core::{Candidate, Rgba, ThemeConfig};

const BUFFER_SCALE: i32 = 2;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Normal,
    Semantic,
    Privacy,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum PopupContent {
    Hidden,
    Hint {
        badge: String,
        text: String,
        accent: AccentKind,
    },
    Candidates {
        badge: String,
        preedit: String,
        candidates: Vec<Candidate>,
        selected_index: usize,
        hint: Option<String>,
    },
}

/// Manages the native Wayland `zwp_input_popup_surface_v2` and renders Zeta's
/// minimal, borderless, themeable 1-line floating capsule with HiDPI Cairo + Pango.
pub struct PopupRenderer {
    theme_path: Option<PathBuf>,
    last_theme_mtime: Option<SystemTime>,
    pub theme: ThemeConfig,
    surface: Option<WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    buffer: Option<WlBuffer>,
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
            buffer: None,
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

    pub fn show<D>(
        &mut self,
        content: &PopupContent,
        compositor: &WlCompositor,
        shm: &WlShm,
        im: &ZwpInputMethodV2,
        qh: &QueueHandle<D>,
    ) where
        D: wayland_client::Dispatch<WlSurface, ()>
            + wayland_client::Dispatch<ZwpInputPopupSurfaceV2, ()>
            + wayland_client::Dispatch<wayland_client::protocol::wl_shm_pool::WlShmPool, ()>
            + wayland_client::Dispatch<WlBuffer, ()>
            + 'static,
    {
        match content {
            PopupContent::Hidden => {
                self.hide();
                return;
            }
            PopupContent::Hint { accent, .. } => {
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

        let Ok((width_logical, height_logical, rgba_bytes)) = render_capsule_argb(&self.theme, content)
        else {
            return;
        };

        if self.surface.is_none() || self.popup.is_none() {
            let surf = compositor.create_surface(qh, ());
            let pop = im.get_input_popup_surface(&surf, qh, ());
            self.surface = Some(surf);
            self.popup = Some(pop);
        }

        let width_px = width_logical * BUFFER_SCALE;
        let height_px = height_logical * BUFFER_SCALE;
        let stride = width_px * 4;

        let Ok(fd) = create_shm_fd(&rgba_bytes) else {
            return;
        };
        let pool = shm.create_pool(fd.as_fd(), rgba_bytes.len() as i32, qh, ());
        let new_buf = pool.create_buffer(0, width_px, height_px, stride, ShmFormat::Argb8888, qh, ());
        pool.destroy();

        if let Some(ref surf) = self.surface {
            surf.set_buffer_scale(BUFFER_SCALE);
            surf.attach(Some(&new_buf), 0, 0);
            surf.damage_buffer(0, 0, width_px, height_px);
            surf.commit();
        }
        if let Some(old) = self.buffer.replace(new_buf) {
            old.destroy();
        }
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

fn make_layout(cr: &Context, font_family: &str, pt_size: f64, bold: bool, text: &str) -> pango::Layout {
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

/// Renders the borderless 1-line capsule into premultiplied ARGB8888 pixels at 2x HiDPI scale.
fn render_capsule_argb(theme: &ThemeConfig, content: &PopupContent) -> Result<(i32, i32, Vec<u8>)> {
    // 1. Measure text extents on a tiny scratch surface
    let scratch = ImageSurface::create(Format::ARgb32, 1, 1)?;
    let mcr = Context::new(&scratch)?;

    let pad_x = theme.padding_x;
    let pad_y = theme.padding_y;
    let gap = theme.item_gap;
    let badge_pad_x = 6.5;
    let badge_pad_y = 2.0;

    let (logical_w, logical_h) = match content {
        PopupContent::Hidden => return Ok((1, 1, vec![0; 4 * (BUFFER_SCALE * BUFFER_SCALE) as usize])),
        PopupContent::Hint { badge, text, .. } => {
            let b_lay = make_layout(&mcr, &theme.font_family, theme.badge_font_size, true, badge);
            let (bw, bh) = b_lay.pixel_size();
            let t_lay = make_layout(&mcr, &theme.font_family, theme.font_size, false, text);
            let (tw, th) = t_lay.pixel_size();
            let w = pad_x * 2.0 + (bw as f64 + badge_pad_x * 2.0) + gap + tw as f64;
            let h = pad_y * 2.0 + (bh as f64 + badge_pad_y * 2.0).max(th as f64);
            (w.ceil() as i32 + 2, h.ceil() as i32 + 2)
        }
        PopupContent::Candidates {
            badge,
            preedit,
            candidates,
            selected_index,
            hint,
        } => {
            let b_lay = make_layout(&mcr, &theme.font_family, theme.badge_font_size, true, badge);
            let (bw, bh) = b_lay.pixel_size();
            let mut total_w = pad_x * 2.0 + (bw as f64 + badge_pad_x * 2.0) + gap;
            let mut max_h = bh as f64 + badge_pad_y * 2.0;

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
                total_w += item_w + gap * 0.5;
                max_h = max_h.max(th as f64 + 4.0).max(nh as f64 + 4.0);
            }
            if let Some(h_txt) = hint {
                if !h_txt.is_empty() {
                    let h_lay =
                        make_layout(&mcr, &theme.font_family, theme.badge_font_size, false, h_txt);
                    let (hw, hh) = h_lay.pixel_size();
                    total_w += gap * 0.4 + hw as f64 + 14.0;
                    max_h = max_h.max(hh as f64);
                }
            }
            let w = total_w.clamp(120.0, 1600.0).ceil() as i32 + 8;
            let h = (pad_y * 2.0 + max_h).ceil() as i32 + 2;
            (w, h)
        }
    };

    // 2. Render crisp HiDPI surface
    let mut surface = ImageSurface::create(
        Format::ARgb32,
        logical_w * BUFFER_SCALE,
        logical_h * BUFFER_SCALE,
    )?;
    {
        let cr = Context::new(&surface)?;
        cr.scale(BUFFER_SCALE as f64, BUFFER_SCALE as f64);

        // Clear to transparent
        cr.set_operator(cairo::Operator::Clear);
        cr.paint()?;
        cr.set_operator(cairo::Operator::Over);

        let bw = theme.border_width.max(0.0);
        let inset = bw / 2.0 + 0.5;
        let box_w = logical_w as f64 - inset * 2.0;
        let box_h = logical_h as f64 - inset * 2.0;

        // Capsule background
        draw_rounded_rect(&cr, inset, inset, box_w, box_h, theme.border_radius);
        set_rgba(&cr, theme.bg_rgba());
        cr.fill_preserve()?;

        // Subtle capsule outline (semantic pills get tinted border!)
        let border_col = match content {
            PopupContent::Hint {
                accent: AccentKind::Semantic,
                ..
            } => theme.semantic_rgba(),
            PopupContent::Hint {
                accent: AccentKind::Privacy,
                ..
            } => theme.privacy_rgba(),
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
            PopupContent::Hint {
                badge,
                text,
                accent,
            } => {
                let mut x = pad_x + 1.0;
                let badge_bg = match accent {
                    AccentKind::Normal => theme.accent_rgba(),
                    AccentKind::Semantic => theme.semantic_rgba(),
                    AccentKind::Privacy => theme.privacy_rgba(),
                };
                let b_lay = make_layout(&cr, &theme.font_family, theme.badge_font_size, true, badge);
                let (b_w, b_h) = b_lay.pixel_size();
                let pill_w = b_w as f64 + badge_pad_x * 2.0;
                let pill_h = b_h as f64 + badge_pad_y * 2.0;
                draw_rounded_rect(&cr, x, center_y - pill_h / 2.0, pill_w, pill_h, pill_h / 2.0);
                set_rgba(&cr, badge_bg);
                cr.fill()?;

                set_rgba(&cr, theme.accent_text_rgba());
                cr.move_to(x + badge_pad_x, center_y - b_h as f64 / 2.0);
                pangocairo::functions::show_layout(&cr, &b_lay);
                x += pill_w + gap;

                let t_lay = make_layout(&cr, &theme.font_family, theme.font_size, false, text);
                let (_, t_h) = t_lay.pixel_size();
                set_rgba(&cr, theme.text_rgba());
                cr.move_to(x, center_y - t_h as f64 / 2.0);
                pangocairo::functions::show_layout(&cr, &t_lay);
            }
            PopupContent::Candidates {
                badge,
                preedit,
                candidates,
                selected_index,
                hint,
            } => {
                let mut x = pad_x + 1.0;
                let b_lay = make_layout(&cr, &theme.font_family, theme.badge_font_size, true, badge);
                let (b_w, b_h) = b_lay.pixel_size();
                let pill_w = b_w as f64 + badge_pad_x * 2.0;
                let pill_h = b_h as f64 + badge_pad_y * 2.0;
                draw_rounded_rect(&cr, x, center_y - pill_h / 2.0, pill_w, pill_h, pill_h / 2.0);
                set_rgba(&cr, theme.accent_rgba());
                cr.fill()?;
                set_rgba(&cr, theme.accent_text_rgba());
                cr.move_to(x + badge_pad_x, center_y - b_h as f64 / 2.0);
                pangocairo::functions::show_layout(&cr, &b_lay);
                x += pill_w + gap;

                if !preedit.is_empty() {
                    let p_lay = make_layout(&cr, &theme.font_family, theme.font_size, true, preedit);
                    let (pw, ph) = p_lay.pixel_size();
                    set_rgba(&cr, theme.accent_rgba());
                    cr.move_to(x, center_y - ph as f64 / 2.0);
                    pangocairo::functions::show_layout(&cr, &p_lay);
                    x += pw as f64 + gap * 0.6;

                    // Vertical subtle hairline divider
                    set_rgba(&cr, theme.border_rgba());
                    cr.set_line_width(1.0);
                    cr.move_to(x, pad_y + 2.0);
                    cr.line_to(x, logical_h as f64 - pad_y - 2.0);
                    cr.stroke()?;
                    x += gap * 0.6;
                }

                for (idx, cand) in candidates.iter().enumerate() {
                    let selected = idx == *selected_index;
                    let num_str = format!("{}", idx + 1);
                    let num_lay =
                        make_layout(&cr, &theme.font_family, theme.badge_font_size, true, &num_str);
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
                            (theme.border_radius - 3.0).max(4.0),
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

                    x += item_w + gap * 0.5;
                }

                if let Some(h_txt) = hint {
                    if !h_txt.is_empty() {
                        let h_lay =
                            make_layout(&cr, &theme.font_family, theme.badge_font_size, false, h_txt);
                        let (_, hh) = h_lay.pixel_size();
                        set_rgba(&cr, theme.muted_rgba());
                        cr.move_to(x + gap * 0.4, center_y - hh as f64 / 2.0);
                        pangocairo::functions::show_layout(&cr, &h_lay);
                    }
                }
            }
        }
    }

    surface.flush();
    let data = surface.data()?;
    Ok((logical_w, logical_h, data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::{CandidateLang, CandidateSource};

    #[test]
    fn renders_semantic_hint_and_candidate_capsules_to_nonempty_argb() {
        let theme = ThemeConfig::preset("catppuccin-mocha");

        let (w1, h1, bytes1) = render_capsule_argb(
            &theme,
            &PopupContent::Hint {
                badge: "语义".into(),
                text: "语义建议: 予以验证 → 语义验证 (Alt+Return 采纳)".into(),
                accent: AccentKind::Semantic,
            },
        )
        .unwrap();
        assert!(w1 > 100 && h1 > 20);
        assert_eq!(bytes1.len(), (w1 * BUFFER_SCALE * h1 * BUFFER_SCALE * 4) as usize);
        assert!(bytes1.iter().any(|&b| b != 0));

        let (w2, h2, bytes2) = render_capsule_argb(
            &theme,
            &PopupContent::Candidates {
                badge: "选词".into(),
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
                hint: Some("1/3页".into()),
            },
        )
        .unwrap();
        assert!(w2 > 140 && h2 > 20);
        assert_eq!(bytes2.len(), (w2 * BUFFER_SCALE * h2 * BUFFER_SCALE * 4) as usize);
        assert!(bytes2.iter().any(|&b| b != 0));
    }
}
