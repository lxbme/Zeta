use std::path::PathBuf;
use std::process::{Command, Stdio};

use ksni::blocking::TrayMethods;
use ksni::menu::{RadioGroup, RadioItem, StandardItem};
use ksni::{Category, Icon, MenuItem, Status, ToolTip, Tray};
use zeta_core::{InputMode, SemanticApplyMode};
use zeta_protocol::{DaemonRequest, DaemonResponse, RuntimeConfigPatch};

use crate::client::DaemonClient;

pub struct ZetaTrayHandle {
    _handle: ksni::blocking::Handle<ZetaTray>,
}

struct ZetaTray {
    client: DaemonClient,
    input_mode: InputMode,
    semantic_enabled: bool,
    semantic_apply_mode: SemanticApplyMode,
    llm_profile: String,
    icons: Vec<Icon>,
}

impl ZetaTray {
    fn new(socket_path: PathBuf) -> Self {
        let client = DaemonClient::new(socket_path);
        let mut tray = Self {
            client,
            input_mode: InputMode::StreamReplace,
            semantic_enabled: true,
            semantic_apply_mode: SemanticApplyMode::Suggest,
            llm_profile: "local".to_string(),
            icons: vec![render_zeta_tray_icon(24), render_zeta_tray_icon(48)],
        };
        tray.sync_from_daemon();
        tray
    }

    fn sync_from_daemon(&mut self) {
        if let Some(DaemonResponse::Status {
            input_mode,
            semantic_enabled,
            semantic_apply_mode,
            llm_profile,
            ..
        }) = self.client.request(&DaemonRequest::Status)
        {
            self.input_mode = input_mode;
            self.semantic_enabled = semantic_enabled;
            self.semantic_apply_mode = semantic_apply_mode;
            self.llm_profile = llm_profile;
        }
    }

    fn launch_gui(&self) {
        let mut candidates = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(home).join(".local/bin/zeta-gui"));
        }
        candidates.push(PathBuf::from("zeta-gui"));

        for bin in candidates {
            if bin.is_absolute() && !bin.exists() {
                continue;
            }
            match Command::new(&bin)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(_) => return,
                Err(e) => tracing::debug!(bin = %bin.display(), error = %e, "failed to launch zeta-gui"),
            }
        }
        tracing::warn!("zeta-gui binary not found in ~/.local/bin or PATH");
    }
}

impl Tray for ZetaTray {
    fn id(&self) -> String {
        "zeta-ime".to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn title(&self) -> String {
        "Zeta 输入法".to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let mode_str = match self.input_mode {
            InputMode::StreamReplace => "流式原地替换",
            InputMode::PreeditPopup => "传统候选弹窗",
        };
        let sem_str = if !self.semantic_enabled {
            "关闭"
        } else {
            match self.semantic_apply_mode {
                SemanticApplyMode::Suggest => "轻提示采纳",
                SemanticApplyMode::AutoApply => "无感回改",
            }
        };
        ToolTip {
            title: "Zeta LLM 智能中英文输入法".to_string(),
            description: format!(
                "模式：{mode_str} · 语义校验：{sem_str}\n模型：{} · 左键打开控制中心",
                self.llm_profile
            ),
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.launch_gui();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mode_idx = match self.input_mode {
            InputMode::StreamReplace => 0,
            InputMode::PreeditPopup => 1,
        };
        let sem_idx = if !self.semantic_enabled {
            2
        } else {
            match self.semantic_apply_mode {
                SemanticApplyMode::Suggest => 0,
                SemanticApplyMode::AutoApply => 1,
            }
        };

        vec![
            MenuItem::Standard(StandardItem {
                label: "打开 Zeta 控制中心".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.launch_gui();
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::RadioGroup(RadioGroup {
                selected: mode_idx,
                select: Box::new(|this: &mut Self, idx| {
                    let mode = if idx == 0 {
                        InputMode::StreamReplace
                    } else {
                        InputMode::PreeditPopup
                    };
                    let _ = this.client.request(&DaemonRequest::UpdateRuntimeConfig {
                        patch: RuntimeConfigPatch {
                            input_mode: Some(mode),
                            ..Default::default()
                        },
                        persist: true,
                    });
                    this.sync_from_daemon();
                }),
                options: vec![
                    RadioItem {
                        label: "流式原地替换模式".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "传统候选弹窗模式".to_string(),
                        ..Default::default()
                    },
                ],
            }),
            MenuItem::Separator,
            MenuItem::RadioGroup(RadioGroup {
                selected: sem_idx,
                select: Box::new(|this: &mut Self, idx| {
                    let patch = match idx {
                        0 => RuntimeConfigPatch {
                            semantic_enabled: Some(true),
                            semantic_apply_mode: Some(SemanticApplyMode::Suggest),
                            ..Default::default()
                        },
                        1 => RuntimeConfigPatch {
                            semantic_enabled: Some(true),
                            semantic_apply_mode: Some(SemanticApplyMode::AutoApply),
                            ..Default::default()
                        },
                        _ => RuntimeConfigPatch {
                            semantic_enabled: Some(false),
                            ..Default::default()
                        },
                    };
                    let _ = this.client.request(&DaemonRequest::UpdateRuntimeConfig {
                        patch,
                        persist: true,
                    });
                    this.sync_from_daemon();
                }),
                options: vec![
                    RadioItem {
                        label: "语义校验：轻提示采纳".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "语义校验：无感回改".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "语义校验：关闭".to_string(),
                        ..Default::default()
                    },
                ],
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "热重载配置与词库".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.client.request(&DaemonRequest::ReloadConfig);
                    this.sync_from_daemon();
                }),
                ..Default::default()
            }),
        ]
    }
}

/// Spawns Zeta's persistent StatusNotifierItem tray icon for Waybar / Plasma / Swaybar.
pub fn spawn_waybar_tray(socket_path: PathBuf) -> Option<ZetaTrayHandle> {
    let tray = ZetaTray::new(socket_path);
    match tray.spawn() {
        Ok(handle) => {
            tracing::info!("registered Waybar StatusNotifierItem tray icon (zeta-ime)");
            Some(ZetaTrayHandle { _handle: handle })
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not register StatusNotifierItem tray icon (non-fatal)");
            None
        }
    }
}

/// Renders a crisp anti-aliased Zeta 'Z' badge icon in SNI network-byte-order ARGB32.
fn render_zeta_tray_icon(size: i32) -> Icon {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let aa = 1.6 / (size as f64);

    let sdf_round_box = |px: f64, py: f64, bx: f64, by: f64, r: f64| -> f64 {
        let qx = px.abs() - bx + r;
        let qy = py.abs() - by + r;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    };

    let dist_seg = |px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64| -> f64 {
        let (vx, vy) = (bx - ax, by - ay);
        let (wx, wy) = (px - ax, py - ay);
        let t = ((wx * vx + wy * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
        (px - (ax + t * vx)).hypot(py - (ay + t * vy))
    };

    for y in 0..size {
        let ny = (y as f64 + 0.5) / (size as f64) * 2.0 - 1.0;
        for x in 0..size {
            let nx = (x as f64 + 0.5) / (size as f64) * 2.0 - 1.0;
            let d_bg = sdf_round_box(nx, ny, 0.88, 0.88, 0.38);
            let bg_a = (0.5 - d_bg / aa).clamp(0.0, 1.0);
            if bg_a <= 0.0 {
                continue;
            }

            // Crisp monochrome obsidian pill with subtle light rim (matches Waybar & shadcn/ui)
            let mut r = 24.0;
            let mut g = 24.0;
            let mut b = 27.0;

            let d_ring = (d_bg + 0.05).abs() - 0.032;
            let ring_a = (0.5 - d_ring / aa).clamp(0.0, 1.0) * 0.55;
            r = r * (1.0 - ring_a) + 212.0 * ring_a;
            g = g * (1.0 - ring_a) + 212.0 * ring_a;
            b = b * (1.0 - ring_a) + 216.0 * ring_a;

            // Bold geometric 'Z' mark in crisp bright off-white -> sky-blue accent
            let d1 = dist_seg(nx, ny, -0.38, -0.36, 0.38, -0.36);
            let d2 = dist_seg(nx, ny, 0.38, -0.36, -0.38, 0.36);
            let d3 = dist_seg(nx, ny, -0.38, 0.36, 0.38, 0.36);
            let d_z = d1.min(d2).min(d3) - 0.125;
            let z_a = (0.5 - d_z / aa).clamp(0.0, 1.0);
            if z_a > 0.0 {
                let tz = ((nx + 0.4) / 0.8).clamp(0.0, 1.0);
                let zr = 250.0 * (1.0 - tz) + 147.0 * tz;
                let zg = 250.0 * (1.0 - tz) + 197.0 * tz;
                let zb = 252.0 * (1.0 - tz) + 253.0 * tz;
                r = r * (1.0 - z_a) + zr * z_a;
                g = g * (1.0 - z_a) + zg * z_a;
                b = b * (1.0 - z_a) + zb * z_a;
            }

            let idx = ((y * size + x) * 4) as usize;
            // SNI icon_pixmap uses big-endian ARGB32: [A, R, G, B]
            data[idx] = (bg_a * 255.0).round().clamp(0.0, 255.0) as u8;
            data[idx + 1] = r.round().clamp(0.0, 255.0) as u8;
            data[idx + 2] = g.round().clamp(0.0, 255.0) as u8;
            data[idx + 3] = b.round().clamp(0.0, 255.0) as u8;
        }
    }

    Icon {
        width: size,
        height: size,
        data,
    }
}
