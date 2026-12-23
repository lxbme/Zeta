use std::{cell::OnceCell, sync::Arc};
use tokio::sync::RwLock;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND},
        System::Threading::*,
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::PWSTR,
};
use zeta_platform::WindowTracker;
use zeta_types::WindowInfo;

struct Foreground;

pub fn detect_window_tracker() -> Arc<dyn WindowTracker> {
    Arc::new(Foreground)
}

// WINEVENT_OUTOFCONTEXT dispatches callbacks on the installing thread.
thread_local! {
    static ACTIVE: OnceCell<Arc<RwLock<WindowInfo>>> = const { OnceCell::new() };
}

fn current() -> WindowInfo {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return WindowInfo::default();
        }
        let mut path = [0; 1024];
        let mut size = path.len() as u32;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        let app_class = process
            .ok()
            .and_then(|handle| {
                let result = QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(path.as_mut_ptr()),
                    &mut size,
                );
                let _ = CloseHandle(handle);
                result.ok()?;
                let path = String::from_utf16_lossy(&path[..size as usize]);
                path.rsplit('\\').next().map(str::to_owned)
            })
            .unwrap_or_default();
        let mut title = [0; 512];
        let n = GetWindowTextW(hwnd, &mut title);
        WindowInfo {
            app_class,
            app_title: String::from_utf16_lossy(&title[..n as usize]),
        }
    }
}

fn publish() {
    ACTIVE.with(|tracker| {
        if let Some(active) = tracker.get() {
            let next = current();
            *active.blocking_write() = next;
        }
    });
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    publish();
}

impl WindowTracker for Foreground {
    fn name(&self) -> &'static str {
        "win32_foreground"
    }

    fn spawn(&self, active: Arc<RwLock<WindowInfo>>) {
        std::thread::spawn(move || unsafe {
            ACTIVE.with(|slot| {
                let _ = slot.set(active);
            });
            let hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            if hook.is_invalid() {
                return;
            }
            publish();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
            let _ = UnhookWinEvent(hook);
        });
    }
}
