//! Select native capabilities here, keeping the control plane platform-neutral.
#[cfg(target_os = "linux")]
pub use zeta_linux::{PipeWire as Capture, detect_window_tracker, is_chromium_client};

#[cfg(windows)]
pub use zeta_windows::{Wasapi as Capture, detect_system_ram_gb, detect_window_tracker};

#[cfg(not(windows))]
pub use zeta_core::detect_system_ram_gb;

#[cfg(not(any(target_os = "linux", windows)))]
pub use zeta_platform::Unavailable as Capture;

#[cfg(not(any(target_os = "linux", windows)))]
pub fn detect_window_tracker() -> std::sync::Arc<dyn zeta_platform::WindowTracker> {
    std::sync::Arc::new(zeta_platform::NoopWindowTracker)
}

#[cfg(not(target_os = "linux"))]
pub fn is_chromium_client(_: &str) -> bool {
    // Virtual Backspace delivery is a Wayland Chromium workaround.
    false
}
