mod hyprland;
mod niri;
mod sway;
mod wlr_toplevel;
use std::sync::Arc;
use tokio::sync::RwLock;
use zeta_platform::{NoopWindowTracker, WindowTracker};
use zeta_types::WindowInfo;

pub struct HyprlandTracker;

impl WindowTracker for HyprlandTracker {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        hyprland::spawn_hyprland_watcher(active_window);
    }
}

pub struct SwayTracker;

impl WindowTracker for SwayTracker {
    fn name(&self) -> &'static str {
        "sway"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        sway::spawn_sway_watcher(active_window);
    }
}

pub struct NiriTracker;

impl WindowTracker for NiriTracker {
    fn name(&self) -> &'static str {
        "niri"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        niri::spawn_niri_watcher(active_window);
    }
}

pub struct WlrToplevelTracker;

impl WindowTracker for WlrToplevelTracker {
    fn name(&self) -> &'static str {
        "wlr_foreign_toplevel"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        wlr_toplevel::spawn_wlr_toplevel_watcher(active_window);
    }
}

/// Select the compositor once when the daemon starts.
pub fn detect_window_tracker() -> Arc<dyn WindowTracker> {
    let present = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if present("HYPRLAND_INSTANCE_SIGNATURE") {
        Arc::new(HyprlandTracker)
    } else if present("SWAYSOCK") {
        Arc::new(SwayTracker)
    } else if present("NIRI_SOCKET") {
        Arc::new(NiriTracker)
    } else if present("WAYLAND_DISPLAY") {
        Arc::new(WlrToplevelTracker)
    } else {
        Arc::new(NoopWindowTracker)
    }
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
    let id = app_id
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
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
