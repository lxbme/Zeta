//! Native capabilities owned by the Windows daemon.
#![cfg(windows)]
mod audio;
mod window;
pub use audio::Wasapi;
pub use window::detect_window_tracker;

/// Setup and uninstall signal only the daemon whose executable they replace.
/// Use a dedicated waiter so a normal Ctrl+C never blocks runtime shutdown.
pub async fn wait_for_setup_stop() {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{CreateEventW, INFINITE, WaitForSingleObject},
        },
        core::HSTRING,
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let name = HSTRING::from(format!(r"Local\Zeta.Daemon.Stop.{}", std::process::id()));
        // The event is owned and used only by this waiter.
        unsafe {
            if let Ok(event) = CreateEventW(None, true, false, &name) {
                let result = WaitForSingleObject(event, INFINITE);
                let _ = CloseHandle(event);
                if result == WAIT_OBJECT_0 {
                    let _ = tx.send(());
                }
            }
        }
    });
    if rx.await.is_err() {
        // Failure to create the optional maintenance event must not exit Zeta.
        std::future::pending::<()>().await;
    }
}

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
