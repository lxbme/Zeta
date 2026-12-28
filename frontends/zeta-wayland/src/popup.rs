use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_shm::{Format as ShmFormat, WlShm};
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_v2::ZwpInputMethodV2;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2;
use zeta_capsule::{ThemeFrame, hint_timeout, render_theme_with_row_limit, style_for};
pub use zeta_frontend::popup::PopupContent;
use zeta_theme::live::LiveTheme;
#[cfg(test)]
use {zeta_capsule::render_capsule_argb, zeta_types::ThemeConfig};
/// Default scale numerator (over 120) before compositor reports `wp_fractional_scale_v1`.
const DEFAULT_SCALE_120: u32 = 160; // 1.333x fallback, immediately replaced by PreferredScale

fn half_output_width(pixels: i32, scale_120: u32) -> i32 {
    (pixels.saturating_mul(60) / scale_120.clamp(120, 480) as i32).max(300)
}

/// Manages the native Wayland `zwp_input_popup_surface_v2` and renders Zeta's
/// 1:1 macOS Native Pinyin IME floating panel with exact fractional-scale Cairo + Pango.
pub struct PopupRenderer {
    pub theme: LiveTheme,
    surface: Option<WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    buffer: Option<WlBuffer>,
    overflow: Option<Overflow>,
    last_logical_size: (i32, i32),
    bar_width: i32,
    flipped_output_px: Option<i32>,
    pub output: Option<u32>,
    pub scale_120: u32,
    pub last_content: Option<PopupContent>,
    pub hide_deadline: Option<Instant>,
    visible: bool,
}

impl PopupRenderer {
    pub fn new(theme_path: Option<PathBuf>) -> Self {
        Self {
            theme: LiveTheme::new(theme_path, true),
            surface: None,
            popup: None,
            viewport: None,
            fractional_scale: None,
            buffer: None,
            overflow: None,
            last_logical_size: (0, 0),
            bar_width: 0,
            flipped_output_px: None,
            output: None,
            scale_120: DEFAULT_SCALE_120,
            last_content: None,
            hide_deadline: None,
            visible: false,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn owns(&self, surface: &WlSurface) -> bool {
        self.surface.as_ref() == Some(surface)
    }

    pub fn fit_flipped_row(
        &mut self,
        popup: &ZwpInputPopupSurfaceV2,
        x: i32,
        output_px: i32,
    ) -> bool {
        if self.popup.as_ref() != Some(popup)
            || self.theme.snapshot.doc.layout != zeta_theme::Layout::V1
            || !matches!(
                self.last_content,
                Some(PopupContent::Candidates { grid: false, .. })
            )
            || x < self.bar_width - 1
        {
            return false;
        }
        // The compositor flipped the row entirely to the left of the caret.
        // Wayland reports the caret in local coordinates, not screen space.
        // A half-output row fits on at least one side. Pin it until dismissal
        // to avoid a resize loop if the shorter row flips back to the right.
        if self.bar_width <= half_output_width(output_px, self.scale_120)
            || self.flipped_output_px == Some(output_px)
        {
            return false;
        }
        // PreferredScale can arrive after the caret rectangle. Keep the
        // physical width so the next redraw uses the actual output scale.
        self.flipped_output_px = Some(output_px);
        true
    }

    pub fn hide(&mut self) {
        self.flipped_output_px = None;
        self.output = None;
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
        self.overflow = None;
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
        subcompositor: Option<&WlSubcompositor>,
        shm: &WlShm,
        im: &ZwpInputMethodV2,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<D>,
    ) -> bool
    where
        D: wayland_client::Dispatch<WlSurface, ()>
            + wayland_client::Dispatch<wayland_client::protocol::wl_region::WlRegion, ()>
            + wayland_client::Dispatch<WlSubsurface, ()>
            + wayland_client::Dispatch<ZwpInputPopupSurfaceV2, ()>
            + wayland_client::Dispatch<WpViewport, ()>
            + wayland_client::Dispatch<WpFractionalScaleV1, ()>
            + wayland_client::Dispatch<wayland_client::protocol::wl_shm_pool::WlShmPool, ()>
            + wayland_client::Dispatch<WlBuffer, ()>
            + 'static,
    {
        if matches!(content, PopupContent::Hidden) {
            self.hide();
            return false;
        }
        self.hide_deadline = hint_timeout(&style_for(&self.theme.snapshot, content), content)
            .and_then(|d| Instant::now().checked_add(d));

        let use_viewport = viewporter.is_some();
        let effective_scale_120 = if use_viewport {
            self.scale_120.max(120)
        } else {
            ((self.scale_120 + 60) / 120).max(1) * 120
        };

        let row_limit = self
            .flipped_output_px
            .map(|px| half_output_width(px, effective_scale_120));
        let Ok(frame) = render_theme_with_row_limit(
            &self.theme.snapshot,
            content,
            effective_scale_120,
            row_limit,
        ) else {
            return false;
        };
        let (width_logical, height_logical) = (frame.width, frame.height);
        let [left, top, ..] = frame.bare;
        let (bar, outside) = split_frame(frame);
        let Ok(new_buf) = bar.buffer(shm, qh) else {
            return false;
        };

        // If the popup shrinks in either dimension, cleanly unmap & recreate the surface so
        // Hyprland's CInputPopup never leaves stale right/bottom shadow ghost pixels (残影).
        if self.visible
            && (width_logical < self.last_logical_size.0
                || height_logical < self.last_logical_size.1)
        {
            let saved_deadline = self.hide_deadline;
            let flipped = self.flipped_output_px;
            self.hide();
            self.flipped_output_px = flipped;
            self.hide_deadline = saved_deadline;
        }

        if self.surface.is_none() || self.popup.is_none() {
            let surf = compositor.create_surface(qh, ());
            // The IME is keyboard-driven. The enlarged transparent canvas must
            // never steal pointer input from the application below.
            let empty = compositor.create_region(qh, ());
            surf.set_input_region(Some(&empty));
            empty.destroy();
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

        let parent = self.surface.as_ref().unwrap();
        // The compositor positions the IME role using only the original bar.
        // Children are synchronized by default, so the new position and both
        // buffers become visible together on the final parent commit.
        if let (Some(outside), Some(sub)) = (outside, subcompositor)
            && let Ok(buf) = outside.buffer(shm, qh)
        {
            let overlay = self.overflow.get_or_insert_with(|| {
                let surface = compositor.create_surface(qh, ());
                let empty = compositor.create_region(qh, ());
                surface.set_input_region(Some(&empty));
                empty.destroy();
                let role = sub.get_subsurface(&surface, parent, qh, ());
                let viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
                Overflow {
                    surface,
                    role,
                    viewport,
                    buffer: None,
                }
            });
            overlay.role.set_position(-left, -top);
            outside.commit(
                &overlay.surface,
                overlay.viewport.as_ref(),
                &buf,
                effective_scale_120,
            );
            if let Some(old) = overlay.buffer.replace(buf) {
                old.destroy();
            }
        } else {
            self.overflow = None;
        }
        bar.commit(
            parent,
            self.viewport.as_ref(),
            &new_buf,
            effective_scale_120,
        );
        if let Some(old) = self.buffer.replace(new_buf) {
            old.destroy();
        }
        self.last_logical_size = (width_logical, height_logical);
        self.bar_width = bar.logical.0;
        self.last_content = Some(content.clone());
        self.visible = true;
        true
    }
}

struct Overflow {
    surface: WlSurface,
    role: WlSubsurface,
    viewport: Option<WpViewport>,
    buffer: Option<WlBuffer>,
}

impl Drop for Overflow {
    fn drop(&mut self) {
        self.role.destroy();
        if let Some(vp) = &self.viewport {
            vp.destroy();
        }
        self.surface.destroy();
        if let Some(buf) = &self.buffer {
            buf.destroy();
        }
    }
}

struct Plane {
    logical: (i32, i32),
    physical: (i32, i32),
    pixels: Vec<u8>,
}

// Split *after* compositing. Foreground images can cross the panel edge,
// but no pixel is blended twice, even with translucent artwork or shadows.
// Keep the actual bar on the parent even without a subcompositor.
fn split_frame(frame: ThemeFrame) -> (Plane, Option<Plane>) {
    let [_, _, width, height] = frame.bare;
    let mut whole = Plane {
        logical: (frame.width, frame.height),
        physical: (frame.pixel_width, frame.pixel_height),
        pixels: frame.pixels,
    };
    if whole.logical == (width, height) {
        return (whole, None);
    }
    let [x, y, w, h] = frame.bare_pixels;
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let start = ((row * frame.pixel_width + x) * 4) as usize;
        let src = &mut whole.pixels[start..start + (w * 4) as usize];
        pixels.extend_from_slice(src);
        src.fill(0);
    }
    (
        Plane {
            logical: (width, height),
            physical: (w, h),
            pixels,
        },
        Some(whole),
    )
}

impl Plane {
    fn buffer<D>(&self, shm: &WlShm, qh: &QueueHandle<D>) -> Result<WlBuffer>
    where
        D: wayland_client::Dispatch<wayland_client::protocol::wl_shm_pool::WlShmPool, ()>
            + wayland_client::Dispatch<WlBuffer, ()>
            + 'static,
    {
        let (w, h) = self.physical;
        let fd = create_shm_fd(&self.pixels)?;
        let pool = shm.create_pool(fd.as_fd(), self.pixels.len() as i32, qh, ());
        let buf = pool.create_buffer(0, w, h, w * 4, ShmFormat::Argb8888, qh, ());
        pool.destroy();
        Ok(buf)
    }

    fn commit(
        &self,
        surf: &WlSurface,
        viewport: Option<&WpViewport>,
        buf: &WlBuffer,
        scale_120: u32,
    ) {
        if let Some(vp) = viewport {
            surf.set_buffer_scale(1);
            vp.set_destination(self.logical.0, self.logical.1);
        } else {
            surf.set_buffer_scale((scale_120 / 120).clamp(1, 4) as i32);
        }
        surf.attach(Some(buf), 0, 0);
        surf.damage(0, 0, i32::MAX, i32::MAX);
        surf.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surf.commit();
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

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Context, Format, ImageSurface};
    use zeta_frontend::popup::voice;
    use zeta_types::{Candidate, CandidateLang, CandidateSource};

    #[test]
    fn flipped_width_follows_the_reported_scale_after_the_first_frame() {
        assert_eq!(half_output_width(1060, DEFAULT_SCALE_120), 397);
        assert_eq!(half_output_width(1060, 120), 530);
        assert_eq!(half_output_width(1590, 180), 530);
    }

    #[test]
    fn the_bar_owns_its_pixels_even_when_a_portrait_crosses_the_edge() {
        let pixels: Vec<_> = (0..6 * 4 * 4).collect();
        let (bar, outside) = split_frame(ThemeFrame {
            width: 4,
            height: 3,
            pixel_width: 6,
            pixel_height: 4,
            pixels: pixels.clone(),
            bare: [1, 1, 2, 1],
            panel: [1, 1, 2, 1],
            bare_pixels: [1, 1, 3, 2],
        });
        assert_eq!(bar.logical, (2, 1));
        assert_eq!(bar.physical, (3, 2));
        let outside = outside.unwrap();
        assert_eq!(outside.logical, (4, 3));
        for y in 0..4 {
            for x in 0..6 {
                let i = (y * 6 + x) * 4;
                let data = &outside.pixels[i..i + 4];
                if (1..4).contains(&x) && (1..3).contains(&y) {
                    let j = ((y - 1) * 3 + x - 1) * 4;
                    assert_eq!(data, &[0; 4]);
                    assert_eq!(&bar.pixels[j..j + 4], &pixels[i..i + 4]);
                } else {
                    assert_eq!(data, &pixels[i..i + 4]);
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn render_macos_popup_gallery() {
        let out_path =
            std::env::var("ZETA_PREVIEW_PNG").unwrap_or_else(|_| "/tmp/zeta-macos-1to1.ppm".into());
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
                levels: [
                    0, 1, 2, 4, 1, 3, 5, 7, 4, 2, 1, 2, 6, 3, 5, 7, 4, 1, 3, 2, 0,
                ],
                seconds: 12,
                remaining: 108,
                preview: String::new(),
                local: false,
            }),
            PopupContent::Voice(voice::VoiceCapsule::Waiting {
                frame: 0,
                local: true,
                preview: String::new(),
            }),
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
            cr.rectangle(
                0.0,
                (canvas_h / 2) as f64,
                canvas_w as f64,
                (canvas_h / 2) as f64,
            );
            cr.fill().unwrap();

            for (half_idx, preset) in ["macos-light", "macos-dark"].iter().enumerate() {
                let theme = ThemeConfig::preset(preset);
                let mut y = (half_idx as i32) * (canvas_h / 2) + 28;
                for item in &items {
                    let (_, _, pw, ph, bytes) =
                        render_capsule_argb(&theme, item, scale_120).unwrap();
                    let img = ImageSurface::create_for_data(bytes, Format::ARgb32, pw, ph, pw * 4)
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
}
