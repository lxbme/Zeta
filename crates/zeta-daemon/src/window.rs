use std::sync::Arc;

use tokio::sync::RwLock;
use zeta_core::WindowInfo;

use crate::hyprland;

/// Cross-platform window metadata tracker abstraction (Hyprland today; ready for Sway/Niri/macOS/Windows).
pub trait WindowTracker: Send + Sync {
    fn name(&self) -> &'static str;
    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>);
}

pub struct HyprlandTracker;

impl WindowTracker for HyprlandTracker {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>) {
        hyprland::spawn_hyprland_watcher(active_window);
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
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        Arc::new(HyprlandTracker)
    } else {
        Arc::new(NoopWindowTracker)
    }
}
