use std::sync::Arc;

use tokio::sync::RwLock;
use zeta_core::WindowInfo;

#[cfg(unix)]
use crate::{hyprland, niri, sway};
#[cfg(target_os = "linux")]
use crate::wlr_toplevel;

/// Cross-platform window metadata tracker abstraction
/// (Hyprland / Sway / Niri / wlroots foreign-toplevel on Linux; Windows `SetWinEventHook` in Phase 3.4).
pub trait WindowTracker: Send + Sync {
    fn name(&self) -> &'static str;
    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>);
}

#[cfg(unix)]
pub struct HyprlandTracker;

#[cfg(unix)]
impl WindowTracker for HyprlandTracker {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        hyprland::spawn_hyprland_watcher(active_window);
    }
}

#[cfg(unix)]
pub struct SwayTracker;

#[cfg(unix)]
impl WindowTracker for SwayTracker {
    fn name(&self) -> &'static str {
        "sway"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        sway::spawn_sway_watcher(active_window);
    }
}

#[cfg(unix)]
pub struct NiriTracker;

#[cfg(unix)]
impl WindowTracker for NiriTracker {
    fn name(&self) -> &'static str {
        "niri"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        niri::spawn_niri_watcher(active_window);
    }
}

#[cfg(target_os = "linux")]
pub struct WlrToplevelTracker;

#[cfg(target_os = "linux")]
impl WindowTracker for WlrToplevelTracker {
    fn name(&self) -> &'static str {
        "wlr_foreign_toplevel"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        wlr_toplevel::spawn_wlr_toplevel_watcher(active_window);
    }
}

pub struct NoopWindowTracker;

impl WindowTracker for NoopWindowTracker {
    fn name(&self) -> &'static str {
        "frontend_only"
    }

    fn spawn(&self, _active_window: Arc<RwLock<WindowInfo>>) {}
}

/// Auto-detects the best available platform window tracker at daemon startup.
pub fn detect_window_tracker() -> Arc<dyn WindowTracker> {
    #[cfg(unix)]
    {
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|v| !v.is_empty()) {
            return Arc::new(HyprlandTracker);
        }
        if std::env::var_os("SWAYSOCK").is_some_and(|v| !v.is_empty()) {
            return Arc::new(SwayTracker);
        }
        if std::env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()) {
            return Arc::new(NiriTracker);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
            return Arc::new(WlrToplevelTracker);
        }
    }
    #[cfg(windows)]
    {
        // Phase 3.4: Win32 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` tracker will plug in here.
    }
    Arc::new(NoopWindowTracker)
}

/// Match the final app-id component, including reverse-DNS desktop IDs.
/// Window titles can contain arbitrary page content and are never a signal.
pub fn is_chromium_client(app_id: &str) -> bool {
    // Web app IDs include a URL or app key and profile, possibly with dots.
    if app_id.starts_with("chrome-")
        && (app_id.ends_with("-Default") || app_id.contains("-Profile_"))
    {
        return true;
    }
    let id = app_id.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(
        id.as_str(),
        "t3code"
            | "t3-code"
            | "t3 code"
            | "chrome"
            | "chromium"
            | "chromium-browser"
            | "google-chrome"
            | "google-chrome-stable"
            | "google-chrome-beta"
            | "google-chrome-unstable"
            | "brave-browser"
            | "microsoft-edge"
            | "code"
            | "code-oss"
            | "codium"
            | "discord"
            | "slack"
            | "obsidian"
    ) || id
        .strip_prefix("electron")
        .is_some_and(|suffix| suffix.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn chromium_clients_are_identified_by_app_id() {
        for id in [
            "com.t3tools.T3Code",
            "t3-code",
            "electron",
            "electron42",
            "google-chrome",
            "org.chromium.Chromium",
            "com.google.Chrome",
            "chrome-__tmp_example.html-Default",
        ] {
            assert!(super::is_chromium_client(id), "{id}");
        }
        for id in [
            "",
            "org.gnome.TextEditor",
            "my-chrome-notes",
            "electronica",
            "firefox",
        ] {
            assert!(!super::is_chromium_client(id), "{id}");
        }
    }
}
