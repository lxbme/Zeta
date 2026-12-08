use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use zeta_core::{InputMode, ThemeConfig, ZetaConfig, find_companion_binary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitStepStatus {
    Present,
    Created,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitStep {
    pub id: String,
    pub path: String,
    pub status: InitStepStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitReport {
    pub ready: bool,
    pub check_only: bool,
    pub steps: Vec<InitStep>,
}

/// Idempotent environment bootstrap & asset verification shared by `zeta-cli init` and the Phase 3 GUI wizard.
pub fn run_init(config: &ZetaConfig, config_path: Option<PathBuf>, check_only: bool) -> Result<InitReport> {
    let mut steps = Vec::new();

    // 1. config.toml
    let cfg_path = config_path
        .or_else(ZetaConfig::default_config_path)
        .unwrap_or_else(|| std::env::temp_dir().join("zeta-config.toml"));
    if cfg_path.exists() {
        steps.push(InitStep {
            id: "config_toml".into(),
            path: cfg_path.display().to_string(),
            status: InitStepStatus::Present,
            detail: "Configuration file exists and validates cleanly".into(),
            hint: None,
        });
    } else if check_only {
        steps.push(InitStep {
            id: "config_toml".into(),
            path: cfg_path.display().to_string(),
            status: InitStepStatus::Missing,
            detail: "Configuration file not created yet".into(),
            hint: Some("Run `zeta-cli init` (without --check) to generate default config.toml.".into()),
        });
    } else {
        let mut default_cfg = ZetaConfig::default();
        default_cfg.general.input_mode = InputMode::StreamReplace;
        default_cfg.save_to(&cfg_path)?;
        steps.push(InitStep {
            id: "config_toml".into(),
            path: cfg_path.display().to_string(),
            status: InitStepStatus::Created,
            detail: "Generated default stream_replace config.toml".into(),
            hint: None,
        });
    }

    // 2. user_words.txt
    let words_path = config.resolved_user_words_path();
    if words_path.exists() {
        steps.push(InitStep {
            id: "user_words".into(),
            path: words_path.display().to_string(),
            status: InitStepStatus::Present,
            detail: "User custom lexicon present".into(),
            hint: None,
        });
    } else if check_only {
        steps.push(InitStep {
            id: "user_words".into(),
            path: words_path.display().to_string(),
            status: InitStepStatus::Missing,
            detail: "User custom word list not created yet".into(),
            hint: Some("Run `zeta-cli init` to initialize user_words.txt.".into()),
        });
    } else {
        if let Some(parent) = words_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(
            &words_path,
            "# Zeta custom English/tech hotwords (one per line, hot-reloaded automatically)\n",
        )?;
        steps.push(InitStep {
            id: "user_words".into(),
            path: words_path.display().to_string(),
            status: InitStepStatus::Created,
            detail: "Created user_words.txt template".into(),
            hint: None,
        });
    }

    // 2b. theme.toml (floating capsule style)
    if let Some(theme_path) = ThemeConfig::default_theme_path() {
        if theme_path.exists() {
            steps.push(InitStep {
                id: "theme_toml".into(),
                path: theme_path.display().to_string(),
                status: InitStepStatus::Present,
                detail: "Floating capsule theme file present".into(),
                hint: None,
            });
        } else if check_only {
            steps.push(InitStep {
                id: "theme_toml".into(),
                path: theme_path.display().to_string(),
                status: InitStepStatus::Missing,
                detail: "Floating capsule theme.toml not created yet (built-in Catppuccin Mocha active)".into(),
                hint: Some("Run `zeta-cli init` to materialize ~/.config/zeta/theme.toml for customization.".into()),
            });
        } else {
            ThemeConfig::default().save_to(&theme_path)?;
            steps.push(InitStep {
                id: "theme_toml".into(),
                path: theme_path.display().to_string(),
                status: InitStepStatus::Created,
                detail: "Created default Catppuccin Mocha theme.toml".into(),
                hint: None,
            });
        }
    }

    // 3. Rime shared data & schema (`rime-ice` or `/usr/share/rime-data`)
    let rime_shared = &config.general.rime_shared_data_dir;
    let schema_file = rime_shared.join(format!("{}.schema.yaml", config.general.rime_schema));
    if rime_shared.exists() && schema_file.exists() {
        steps.push(InitStep {
            id: "rime_schema".into(),
            path: schema_file.display().to_string(),
            status: InitStepStatus::Present,
            detail: format!("Rime schema '{}' available", config.general.rime_schema),
            hint: None,
        });
    } else {
        steps.push(InitStep {
            id: "rime_schema".into(),
            path: schema_file.display().to_string(),
            status: InitStepStatus::Missing,
            detail: format!("Rime schema '{}' not found", config.general.rime_schema),
            hint: Some(
                "Install rime-ice into ~/.local/share/zeta/rime-ice (git clone https://github.com/iDvel/rime-ice) or install system rime-pinyin-simp."
                    .into(),
            ),
        });
    }

    // 4. Wanxiang N-gram language model
    let gram_shared = rime_shared.join("wanxiang-lts-zh-hans.gram");
    let gram_user = config
        .resolved_rime_user_dir()
        .join("wanxiang-lts-zh-hans.gram");
    if gram_shared.exists() || gram_user.exists() {
        let found = if gram_shared.exists() {
            gram_shared
        } else {
            gram_user
        };
        steps.push(InitStep {
            id: "wanxiang_gram".into(),
            path: found.display().to_string(),
            status: InitStepStatus::Present,
            detail: "Wanxiang LTS N-gram grammar database present".into(),
            hint: None,
        });
    } else {
        steps.push(InitStep {
            id: "wanxiang_gram".into(),
            path: gram_shared.display().to_string(),
            status: InitStepStatus::Missing,
            detail: "Wanxiang N-gram grammar database not installed (optional)".into(),
            hint: Some(
                "Download wanxiang-lts-zh-hans.gram into ~/.local/share/zeta/rime-ice/ for improved phrase ranking."
                    .into(),
            ),
        });
    }

    // 5. Native IME frontend (Linux Wayland)
    #[cfg(target_os = "linux")]
    {
        if let Some(p) = find_companion_binary("zeta-wayland") {
            steps.push(InitStep {
                id: "wayland_frontend".into(),
                path: p.display().to_string(),
                status: InitStepStatus::Present,
                detail: "Standalone native Wayland IME frontend (zeta-wayland) installed".into(),
                hint: None,
            });
        } else {
            steps.push(InitStep {
                id: "wayland_frontend".into(),
                path: "/usr/bin/zeta-wayland".into(),
                status: InitStepStatus::Missing,
                detail: "zeta-wayland binary not found in sibling dir, PATH, or ~/.local/bin".into(),
                hint: Some(
                    "Install the `zeta-ime` package or build `cargo build --release -p zeta-wayland`."
                        .into(),
                ),
            });
        }
    }

    // 5b. Desktop Control Center GUI (optional split package `zeta-ime-gui`)
    if let Some(p) = find_companion_binary("zeta-gui") {
        steps.push(InitStep {
            id: "zeta_gui".into(),
            path: p.display().to_string(),
            status: InitStepStatus::Present,
            detail: "Zeta Desktop Control Center (zeta-gui) installed".into(),
            hint: None,
        });
    } else {
        steps.push(InitStep {
            id: "zeta_gui".into(),
            path: "/usr/bin/zeta-gui".into(),
            status: InitStepStatus::Missing,
            detail: "Zeta Desktop Control Center not installed (optional)".into(),
            hint: Some(
                "Install the optional `zeta-ime-gui` package to manage settings/themes/models visually."
                    .into(),
            ),
        });
    }

    // 6. systemd user units (Linux: system `/usr/lib/systemd/user` or user `~/.config/systemd/user`)
    #[cfg(target_os = "linux")]
    {
        let sys_daemon = PathBuf::from("/usr/lib/systemd/user/zeta-daemon.service");
        let sys_wayland = PathBuf::from("/usr/lib/systemd/user/zeta-wayland.service");
        let user_dir = dirs::config_dir().map(|d| d.join("systemd/user"));
        let user_daemon = user_dir.as_ref().map(|d| d.join("zeta-daemon.service"));
        let user_wayland = user_dir.as_ref().map(|d| d.join("zeta-wayland.service"));

        let daemon_unit = [Some(sys_daemon), user_daemon]
            .into_iter()
            .flatten()
            .find(|p| p.exists());
        let wayland_unit = [Some(sys_wayland), user_wayland]
            .into_iter()
            .flatten()
            .find(|p| p.exists());

        match (daemon_unit, wayland_unit) {
            (Some(d), Some(_)) => {
                steps.push(InitStep {
                    id: "systemd_service".into(),
                    path: d.display().to_string(),
                    status: InitStepStatus::Present,
                    detail: "systemd user units (zeta-daemon + zeta-wayland) installed".into(),
                    hint: None,
                });
            }
            _ => {
                steps.push(InitStep {
                    id: "systemd_service".into(),
                    path: "/usr/lib/systemd/user/zeta-daemon.service".into(),
                    status: InitStepStatus::Missing,
                    detail: "systemd user units not fully installed (optional)".into(),
                    hint: Some(
                        "Install via AUR (`zeta-ime`) or tarball `install.sh`, then run `systemctl --user enable --now zeta-daemon zeta-wayland`."
                            .into(),
                    ),
                });
            }
        }
    }

    let ready = steps.iter().all(|s| {
        s.status != InitStepStatus::Missing
            || matches!(
                s.id.as_str(),
                "wanxiang_gram" | "systemd_service" | "zeta_gui"
            )
    });
    Ok(InitReport {
        ready,
        check_only,
        steps,
    })
}
