//! Select native capabilities here, keeping the control plane platform-neutral.
#[cfg(target_os = "linux")]
pub use zeta_linux::{PipeWire as Capture, detect_window_tracker, is_chromium_client};

#[cfg(not(target_os = "linux"))]
pub use zeta_platform::Unavailable as Capture;

#[cfg(not(target_os = "linux"))]
pub fn detect_window_tracker() -> std::sync::Arc<dyn zeta_platform::WindowTracker> {
    std::sync::Arc::new(zeta_platform::NoopWindowTracker)
}

#[cfg(not(target_os = "linux"))]
pub fn is_chromium_client(_: &str) -> bool {
    // Virtual Backspace delivery is a Wayland Chromium workaround.
    false
}
