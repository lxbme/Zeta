//! Native capabilities owned by the Windows daemon.
#![cfg(windows)]
mod audio;
mod window;
pub use audio::Wasapi;
pub use window::detect_window_tracker;

pub fn detect_system_ram_gb() -> u32 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the caller owns this writable structure and initialized its length.
    if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
        (memory.ullTotalPhys as f64 / (1u64 << 30) as f64).round() as u32
    } else {
        0
    }
}
