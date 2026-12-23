use std::ffi::CString;
use std::io::Write;
use std::os::unix::io::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use anyhow::Result;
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
use zeta_capsule::{hint_timeout, render_capsule_argb};
pub use zeta_frontend::popup::PopupContent;
use zeta_types::ThemeConfig;
/// Default scale numerator (over 120) before compositor reports `wp_fractional_scale_v1`.
const DEFAULT_SCALE_120: u32 = 160; // 1.333x fallback, immediately replaced by PreferredScale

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
    ) -> bool
    where
        D: wayland_client::Dispatch<WlSurface, ()>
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
        self.hide_deadline =
            hint_timeout(&self.theme, content).and_then(|d| Instant::now().checked_add(d));

        let use_viewport = viewporter.is_some();
        let effective_scale_120 = if use_viewport {
            self.scale_120.max(120)
        } else {
            ((self.scale_120 + 60) / 120).max(1) * 120
        };

        let Ok((width_logical, height_logical, width_px, height_px, rgba_bytes)) =
            render_capsule_argb(&self.theme, content, effective_scale_120)
        else {
            return false;
        };

        // If the popup shrinks in either dimension, cleanly unmap & recreate the surface so
        // Hyprland's CInputPopup never leaves stale right/bottom shadow ghost pixels (残影).
        if self.visible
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
            return false;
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
        true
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
