//! OS capabilities consumed by the daemon and the speech pipeline.
use std::sync::Arc;
use tokio::sync::RwLock;
use zeta_types::{
    WindowInfo,
    voice::{InputDevice, InputDevices},
};

/// Cross-platform window metadata tracker abstraction
/// (Hyprland / Sway / Niri / wlroots foreign-toplevel on Linux; Windows `SetWinEventHook` in Phase 3.4).
pub trait WindowTracker: Send + Sync {
    fn name(&self) -> &'static str;
    fn spawn(&self, active_window: Arc<RwLock<WindowInfo>>);
}
pub struct NoopWindowTracker;

impl WindowTracker for NoopWindowTracker {
    fn name(&self) -> &'static str {
        "frontend_only"
    }

    fn spawn(&self, _active_window: Arc<RwLock<WindowInfo>>) {}
}

pub type CaptureResult<T> = Result<T, &'static str>;

/// Signed 16-bit mono PCM, 16 kHz. Reads must be cancellation safe.
/// Finishing drains at most the bytes left in the caller's duration budget.
/// Dropping without finishing cancels the recording.
pub trait Microphone: Sized + Send {
    fn input_devices() -> impl Future<Output = CaptureResult<InputDevices>> + Send;
    fn start(device: Option<&InputDevice>) -> impl Future<Output = CaptureResult<Self>> + Send;
    fn read(
        &mut self,
        dst: &mut [u8],
        started: bool,
    ) -> impl Future<Output = CaptureResult<usize>> + Send;
    fn finish(
        self,
        pcm: &mut Vec<u8>,
        remaining: usize,
    ) -> impl Future<Output = CaptureResult<()>> + Send;
}

/// Platforms without a capture backend never try to launch Linux commands.
pub enum Unavailable {}
impl Microphone for Unavailable {
    async fn input_devices() -> CaptureResult<InputDevices> {
        Err("当前平台尚不支持录音")
    }
    async fn start(_: Option<&InputDevice>) -> CaptureResult<Self> {
        Err("当前平台尚不支持录音")
    }
    async fn read(&mut self, _: &mut [u8], _: bool) -> CaptureResult<usize> {
        match *self {}
    }
    async fn finish(self, _: &mut Vec<u8>, _: usize) -> CaptureResult<()> {
        match self {}
    }
}
