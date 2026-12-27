use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ksni::blocking::TrayMethods;
use ksni::menu::{RadioGroup, RadioItem, StandardItem};
use ksni::{Category, Icon, MenuItem, OfflineReason, Status, ToolTip, Tray};
use zeta_client::tray::{TrayAction, TrayClient, TrayStatus};
use zeta_types::{InputMode, SemanticApplyMode};

use crate::client::make_nonblocking_pipe;

struct QuitSignal {
    requested: AtomicBool,
    wake_write_fd: Option<OwnedFd>,
}

impl QuitSignal {
    fn new(wake_write_fd: Option<OwnedFd>) -> Self {
        Self {
            requested: AtomicBool::new(false),
            wake_write_fd,
        }
    }

    fn request_quit(&self) {
        self.requested.store(true, Ordering::SeqCst);
        if let Some(ref fd) = self.wake_write_fd {
            let byte = [1u8];
            unsafe {
                libc::write(fd.as_raw_fd(), byte.as_ptr() as *const libc::c_void, 1);
            }
        }
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

/// Lifecycle handle for Zeta's resilient StatusNotifierItem tray supervisor.
/// Dropping this handle cleanly unregisters the tray item and joins the background thread.
pub struct ZetaTrayHandle {
    coordinator: Arc<TrayCoordinator>,
    quit_signal: Arc<QuitSignal>,
    quit_read_fd: Option<OwnedFd>,
    thread: Option<JoinHandle<()>>,
}

impl ZetaTrayHandle {
    pub fn quit_fd(&self) -> Option<RawFd> {
        self.quit_read_fd.as_ref().map(|fd| fd.as_raw_fd())
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_signal.is_requested()
    }
}

impl Drop for ZetaTrayHandle {
    fn drop(&mut self) {
        self.coordinator.request_shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatcherPhase {
    Spawning,
    Online,
    WaitingInitialWatcher,
    WatcherGone,
    RegistrationError,
}

struct TrayShared {
    phase: WatcherPhase,
    needs_daemon_sync: bool,
    shutdown: bool,
}

struct TrayCoordinator {
    state: Mutex<TrayShared>,
    cv: Condvar,
}

impl TrayCoordinator {
    fn new() -> Self {
        Self {
            state: Mutex::new(TrayShared {
                phase: WatcherPhase::Spawning,
                needs_daemon_sync: false,
                shutdown: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn begin_spawn(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.phase = WatcherPhase::Spawning;
        guard.needs_daemon_sync = false;
    }

    fn finish_spawn_ok(&self) -> WatcherPhase {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.phase == WatcherPhase::Spawning {
            guard.phase = WatcherPhase::Online;
        }
        guard.phase
    }

    fn on_watcher_online(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.phase = WatcherPhase::Online;
        guard.needs_daemon_sync = true;
        self.cv.notify_all();
    }

    fn on_watcher_offline(&self, is_error: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.phase = if guard.phase == WatcherPhase::Spawning {
            WatcherPhase::WaitingInitialWatcher
        } else if is_error {
            WatcherPhase::RegistrationError
        } else {
            WatcherPhase::WatcherGone
        };
        self.cv.notify_all();
    }

    fn request_shutdown(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutdown = true;
        self.cv.notify_all();
    }
}

struct ZetaTray {
    client: TrayClient,
    input_mode: InputMode,
    semantic_enabled: bool,
    semantic_apply_mode: SemanticApplyMode,
    llm_profile: String,
    icons: Vec<Icon>,
    coordinator: Arc<TrayCoordinator>,
    quit_signal: Arc<QuitSignal>,
}

impl ZetaTray {
    fn new(
        socket_path: PathBuf,
        icons: Vec<Icon>,
        coordinator: Arc<TrayCoordinator>,
        quit_signal: Arc<QuitSignal>,
    ) -> Self {
        let client = TrayClient::new(socket_path);
        let mut tray = Self {
            client,
            input_mode: InputMode::StreamReplace,
            semantic_enabled: true,
            semantic_apply_mode: SemanticApplyMode::Suggest,
            llm_profile: "local".to_string(),
            icons,
            coordinator,
            quit_signal,
        };
        tray.sync_from_daemon();
        tray
    }

    fn sync_from_daemon(&mut self) {
        if let Some(TrayStatus {
            input_mode,
            semantic_enabled,
            semantic_apply_mode,
            llm_profile,
            ..
        }) = self.client.status()
        {
            self.input_mode = input_mode;
            self.semantic_enabled = semantic_enabled;
            self.semantic_apply_mode = semantic_apply_mode;
            self.llm_profile = llm_profile;
        }
    }

    fn launch_gui(&self) {
        if let Some(bin) = zeta_types::find_companion_binary("zeta-gui") {
            match Command::new(&bin)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(_) => return,
                Err(e) => {
                    tracing::warn!(bin = %bin.display(), error = %e, "failed to launch zeta-gui");
                }
            }
        }
        tracing::warn!("zeta-gui binary not found (install zeta-ime-gui or use zeta-cli)");
        let _ = Command::new("notify-send")
            .args([
                "--app-name=Zeta",
                "未安装 Zeta 控制中心 (zeta-gui)",
                "请安装 zeta-ime-gui 软件包，或使用 `zeta-cli` 管理设置。",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

impl Tray for ZetaTray {
    fn id(&self) -> String {
        "zeta-ime".to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn title(&self) -> String {
        "Zeta 输入法".to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let mode_str = match self.input_mode {
            InputMode::StreamReplace => "流式原地替换",
            InputMode::PreeditPopup => "传统候选弹窗",
        };
        let sem_str = if !self.semantic_enabled {
            "关闭"
        } else {
            match self.semantic_apply_mode {
                SemanticApplyMode::Suggest => "轻提示采纳",
                SemanticApplyMode::AutoApply => "无感回改",
            }
        };
        ToolTip {
            title: "Zeta LLM 智能中英文输入法".to_string(),
            description: format!(
                "模式：{mode_str} · 语义校验：{sem_str}\n模型：{} · 左键打开控制中心",
                self.llm_profile
            ),
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.launch_gui();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mode_idx = match self.input_mode {
            InputMode::StreamReplace => 0,
            InputMode::PreeditPopup => 1,
        };
        let sem_idx = if !self.semantic_enabled {
            2
        } else {
            match self.semantic_apply_mode {
                SemanticApplyMode::Suggest => 0,
                SemanticApplyMode::AutoApply => 1,
            }
        };

        vec![
            MenuItem::Standard(StandardItem {
                label: "打开 Zeta 控制中心".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.launch_gui();
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::RadioGroup(RadioGroup {
                selected: mode_idx,
                select: Box::new(|this: &mut Self, idx| {
                    let mode = if idx == 0 {
                        InputMode::StreamReplace
                    } else {
                        InputMode::PreeditPopup
                    };
                    this.client.apply(TrayAction::InputMode(mode));
                    this.sync_from_daemon();
                }),
                options: vec![
                    RadioItem {
                        label: "流式原地替换模式".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "传统候选弹窗模式".to_string(),
                        ..Default::default()
                    },
                ],
            }),
            MenuItem::Separator,
            MenuItem::RadioGroup(RadioGroup {
                selected: sem_idx,
                select: Box::new(|this: &mut Self, idx| {
                    let mode = match idx {
                        0 => Some(SemanticApplyMode::Suggest),
                        1 => Some(SemanticApplyMode::AutoApply),
                        _ => None,
                    };
                    this.client.apply(TrayAction::Semantic(mode));
                    this.sync_from_daemon();
                }),
                options: vec![
                    RadioItem {
                        label: "语义校验：轻提示采纳".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "语义校验：无感回改".to_string(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "语义校验：关闭".to_string(),
                        ..Default::default()
                    },
                ],
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "热重载配置与词库".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.client.apply(TrayAction::Reload);
                    this.sync_from_daemon();
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "退出 Zeta".to_string(),
                activate: Box::new(|this: &mut Self| {
                    tracing::info!("quit requested from Waybar tray menu");
                    this.quit_signal.request_quit();
                }),
                ..Default::default()
            }),
        ]
    }

    fn menu_about_to_show(&mut self) {
        self.sync_from_daemon();
    }

    fn watcher_online(&self) {
        tracing::info!(
            "StatusNotifierWatcher came online; registering Waybar tray icon (zeta-ime)"
        );
        self.coordinator.on_watcher_online();
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        let is_error = matches!(reason, OfflineReason::Error(_));
        match &reason {
            OfflineReason::No => {
                tracing::info!(
                    "StatusNotifierWatcher went offline; waiting for tray host to return"
                );
            }
            OfflineReason::Error(err) => {
                tracing::debug!(error = %err, "StatusNotifierWatcher unavailable");
            }
            _ => {
                tracing::debug!(?reason, "StatusNotifierWatcher offline");
            }
        }
        self.coordinator.on_watcher_offline(is_error);
        true
    }
}

trait TraySessionHandle {
    fn is_closed(&self) -> bool;
    fn sync_from_daemon(&self);
    fn shutdown(self);
}

trait TrayBackend {
    type Handle: TraySessionHandle;

    fn spawn(&mut self, coordinator: Arc<TrayCoordinator>) -> Result<Self::Handle, String>;
}

struct KsniHandle(ksni::blocking::Handle<ZetaTray>);

impl TraySessionHandle for KsniHandle {
    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    fn sync_from_daemon(&self) {
        let _ = self.0.update(|tray| tray.sync_from_daemon());
    }

    fn shutdown(self) {
        self.0.shutdown().wait();
    }
}

struct KsniBackend {
    socket_path: PathBuf,
    icons: Vec<Icon>,
    quit_signal: Arc<QuitSignal>,
}

impl TrayBackend for KsniBackend {
    type Handle = KsniHandle;

    fn spawn(&mut self, coordinator: Arc<TrayCoordinator>) -> Result<Self::Handle, String> {
        let tray = ZetaTray::new(
            self.socket_path.clone(),
            self.icons.clone(),
            coordinator,
            self.quit_signal.clone(),
        );
        tray.assume_sni_available(true)
            .spawn()
            .map(KsniHandle)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
struct SupervisorPolicy {
    /// Bounded startup probes after an initial `ServiceUnknown` to close ksni's narrow race
    /// window between its initial registration call and `NameOwnerChanged` subscription.
    initial_reconcile_delays: &'static [Duration],
    /// Initial backoff after hard D-Bus spawn or live re-registration failures.
    initial_error_backoff: Duration,
    /// Upper bound for exponential error backoff.
    max_error_backoff: Duration,
}

const DEFAULT_SUPERVISOR_POLICY: SupervisorPolicy = SupervisorPolicy {
    initial_reconcile_delays: &[
        Duration::from_secs(1),
        Duration::from_secs(3),
        Duration::from_secs(8),
    ],
    initial_error_backoff: Duration::from_millis(500),
    max_error_backoff: Duration::from_secs(10),
};

fn wait_for_shutdown(coordinator: &TrayCoordinator, delay: Duration) -> bool {
    let deadline = Instant::now() + delay;
    let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
    while !guard.shutdown {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let (next, _) = coordinator
            .cv
            .wait_timeout(guard, remaining)
            .unwrap_or_else(|e| e.into_inner());
        guard = next;
    }
    true
}

fn run_tray_supervisor<B: TrayBackend>(
    mut backend: B,
    coordinator: Arc<TrayCoordinator>,
    policy: SupervisorPolicy,
) {
    let mut handle: Option<B::Handle> = None;
    let mut error_backoff = policy.initial_error_backoff;
    let mut reconcile_idx = 0usize;
    let mut logged_spawn_err = false;
    let mut logged_waiting = false;

    loop {
        if coordinator
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown
        {
            break;
        }

        if handle.as_ref().is_some_and(|h| h.is_closed()) {
            handle = None;
        }

        if handle.is_none() {
            coordinator.begin_spawn();
            match backend.spawn(coordinator.clone()) {
                Ok(new_handle) => {
                    error_backoff = policy.initial_error_backoff;
                    logged_spawn_err = false;
                    let phase = coordinator.finish_spawn_ok();
                    handle = Some(new_handle);
                    if phase == WatcherPhase::Online {
                        reconcile_idx = 0;
                        logged_waiting = false;
                        tracing::info!("registered Waybar StatusNotifierItem tray icon (zeta-ime)");
                    } else if !logged_waiting {
                        tracing::info!(
                            "StatusNotifierWatcher not yet available; waiting for Waybar/tray host"
                        );
                        logged_waiting = true;
                    }
                }
                Err(err) => {
                    if !logged_spawn_err {
                        tracing::warn!(
                            error = %err,
                            retry_ms = error_backoff.as_millis() as u64,
                            "could not register StatusNotifierItem tray icon yet; retrying in background"
                        );
                        logged_spawn_err = true;
                    } else {
                        tracing::debug!(
                            error = %err,
                            retry_ms = error_backoff.as_millis() as u64,
                            "retrying StatusNotifierItem tray registration"
                        );
                    }
                    if wait_for_shutdown(&coordinator, error_backoff) {
                        break;
                    }
                    error_backoff = (error_backoff * 2).min(policy.max_error_backoff);
                    continue;
                }
            }
        }

        let mut recreate_handle = false;
        let mut should_sync = false;
        {
            let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutdown {
                break;
            }
            if guard.needs_daemon_sync {
                guard.needs_daemon_sync = false;
                should_sync = true;
            } else {
                match guard.phase {
                    WatcherPhase::Online => {
                        reconcile_idx = 0;
                        error_backoff = policy.initial_error_backoff;
                        logged_waiting = false;
                        drop(
                            coordinator
                                .cv
                                .wait(guard)
                                .unwrap_or_else(|e| e.into_inner()),
                        );
                    }
                    WatcherPhase::WatcherGone | WatcherPhase::Spawning => {
                        reconcile_idx = 0;
                        drop(
                            coordinator
                                .cv
                                .wait(guard)
                                .unwrap_or_else(|e| e.into_inner()),
                        );
                    }
                    WatcherPhase::WaitingInitialWatcher => {
                        if let Some(&delay) = policy.initial_reconcile_delays.get(reconcile_idx) {
                            let deadline = Instant::now() + delay;
                            while !guard.shutdown
                                && !guard.needs_daemon_sync
                                && guard.phase == WatcherPhase::WaitingInitialWatcher
                            {
                                let remaining = deadline.saturating_duration_since(Instant::now());
                                if remaining.is_zero() {
                                    break;
                                }
                                let (next, _) = coordinator
                                    .cv
                                    .wait_timeout(guard, remaining)
                                    .unwrap_or_else(|e| e.into_inner());
                                guard = next;
                            }
                            if !guard.shutdown
                                && !guard.needs_daemon_sync
                                && guard.phase == WatcherPhase::WaitingInitialWatcher
                            {
                                reconcile_idx += 1;
                                recreate_handle = true;
                            }
                        } else {
                            drop(
                                coordinator
                                    .cv
                                    .wait(guard)
                                    .unwrap_or_else(|e| e.into_inner()),
                            );
                        }
                    }
                    WatcherPhase::RegistrationError => {
                        let deadline = Instant::now() + error_backoff;
                        while !guard.shutdown
                            && !guard.needs_daemon_sync
                            && guard.phase == WatcherPhase::RegistrationError
                        {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            let (next, _) = coordinator
                                .cv
                                .wait_timeout(guard, remaining)
                                .unwrap_or_else(|e| e.into_inner());
                            guard = next;
                        }
                        if !guard.shutdown
                            && !guard.needs_daemon_sync
                            && guard.phase == WatcherPhase::RegistrationError
                        {
                            error_backoff = (error_backoff * 2).min(policy.max_error_backoff);
                            recreate_handle = true;
                        }
                    }
                }
            }
        }

        if should_sync {
            if let Some(ref active) = handle {
                active.sync_from_daemon();
            }
            continue;
        }

        if recreate_handle && let Some(old) = handle.take() {
            old.shutdown();
        }
    }

    if let Some(active) = handle.take() {
        active.shutdown();
    }
}

/// Spawns Zeta's persistent StatusNotifierItem tray icon for Waybar / Plasma / Swaybar.
///
/// Runs asynchronously in a background supervisor thread so `zeta-wayland` never blocks
/// IME startup when Waybar or `org.kde.StatusNotifierWatcher` starts later (e.g. after reboot)
/// or restarts mid-session.
pub fn spawn_waybar_tray(socket_path: PathBuf) -> Option<ZetaTrayHandle> {
    let coordinator = Arc::new(TrayCoordinator::new());
    let (quit_read_fd, quit_write_fd) = match make_nonblocking_pipe() {
        Ok((r, w)) => (Some(r), Some(w)),
        Err(e) => {
            tracing::warn!(error = %e, "could not create tray quit wakeup pipe");
            (None, None)
        }
    };
    let quit_signal = Arc::new(QuitSignal::new(quit_write_fd));
    let thread_coordinator = coordinator.clone();
    let backend = KsniBackend {
        socket_path,
        icons: tray_pixmaps(),
        quit_signal: quit_signal.clone(),
    };

    match thread::Builder::new()
        .name("zeta-tray".to_string())
        .spawn(move || run_tray_supervisor(backend, thread_coordinator, DEFAULT_SUPERVISOR_POLICY))
    {
        Ok(thread) => Some(ZetaTrayHandle {
            coordinator,
            quit_signal,
            quit_read_fd,
            thread: Some(thread),
        }),
        Err(e) => {
            tracing::warn!(error = %e, "could not spawn StatusNotifierItem tray thread (non-fatal)");
            None
        }
    }
}

// SNI doesn't expose the panel color or guarantee symbolic recoloring. The
// compact desktop artwork stays legible on both light and dark panels.
fn tray_pixmaps() -> Vec<Icon> {
    [
        include_bytes!("../../../brand/launcher/desktop/dark/zeta-16.png").as_slice(),
        include_bytes!("../../../brand/launcher/desktop/dark/zeta-20.png").as_slice(),
        include_bytes!("../../../brand/launcher/desktop/dark/zeta-24.png").as_slice(),
        include_bytes!("../../../brand/launcher/desktop/dark/zeta-32.png").as_slice(),
        include_bytes!("../../../brand/launcher/desktop/dark/zeta-48.png").as_slice(),
    ]
    .into_iter()
    .filter_map(|png| {
        decode_tray_icon(png)
            .inspect_err(|error| tracing::warn!(%error, "invalid embedded tray icon"))
            .ok()
    })
    .collect()
}

fn decode_tray_icon(png: &[u8]) -> anyhow::Result<Icon> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info()?;
    anyhow::ensure!(reader.output_color_type() == (png::ColorType::Rgba, png::BitDepth::Eight));
    let size = reader
        .output_buffer_size()
        .ok_or(png::DecodingError::LimitsExceeded)?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data)?;
    // SNI requires network-order ARGB32, PNG supplies unpremultiplied RGBA.
    for pixel in data.chunks_exact_mut(4) {
        pixel.rotate_right(1);
    }
    Ok(Icon {
        width: info.width as i32,
        height: info.height as i32,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn tray_artwork_has_transparent_corners_and_monochrome_argb_pixels() {
        let icons = tray_pixmaps();
        assert_eq!(
            icons.iter().map(|i| i.width).collect::<Vec<_>>(),
            [16, 20, 24, 32, 48]
        );
        for icon in icons {
            assert_eq!(icon.width, icon.height);
            assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            assert_eq!(icon.data[0], 0);
            let mut pixels = icon.data.chunks_exact(4);
            assert!(pixels.clone().any(|p| p == [255, 0, 0, 0]));
            assert!(pixels.clone().any(|p| p == [255, 255, 255, 255]));
            assert!(pixels.all(|p| p[1] == p[2] && p[2] == p[3]));
        }
    }

    const FAST_POLICY: SupervisorPolicy = SupervisorPolicy {
        initial_reconcile_delays: &[
            Duration::from_millis(25),
            Duration::from_millis(25),
            Duration::from_millis(25),
        ],
        initial_error_backoff: Duration::from_millis(15),
        max_error_backoff: Duration::from_millis(40),
    };

    #[derive(Clone, Copy)]
    enum SpawnOutcome {
        Online,
        InitialServiceUnknown,
        HardError,
    }

    struct FakeHandle {
        closed: Arc<AtomicBool>,
        sync_count: Arc<AtomicUsize>,
        shutdown_count: Arc<AtomicUsize>,
    }

    impl TraySessionHandle for FakeHandle {
        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }

        fn sync_from_daemon(&self) {
            self.sync_count.fetch_add(1, Ordering::SeqCst);
        }

        fn shutdown(self) {
            self.closed.store(true, Ordering::SeqCst);
            self.shutdown_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct FakeBackend {
        plan: VecDeque<SpawnOutcome>,
        spawn_count: Arc<AtomicUsize>,
        sync_count: Arc<AtomicUsize>,
        shutdown_count: Arc<AtomicUsize>,
    }

    impl FakeBackend {
        fn new(plan: impl Into<VecDeque<SpawnOutcome>>) -> Self {
            Self {
                plan: plan.into(),
                spawn_count: Arc::new(AtomicUsize::new(0)),
                sync_count: Arc::new(AtomicUsize::new(0)),
                shutdown_count: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl TrayBackend for FakeBackend {
        type Handle = FakeHandle;

        fn spawn(&mut self, coordinator: Arc<TrayCoordinator>) -> Result<Self::Handle, String> {
            self.spawn_count.fetch_add(1, Ordering::SeqCst);
            let outcome = self.plan.pop_front().unwrap_or(SpawnOutcome::Online);
            match outcome {
                SpawnOutcome::Online => Ok(FakeHandle {
                    closed: Arc::new(AtomicBool::new(false)),
                    sync_count: self.sync_count.clone(),
                    shutdown_count: self.shutdown_count.clone(),
                }),
                SpawnOutcome::InitialServiceUnknown => {
                    coordinator.on_watcher_offline(true);
                    Ok(FakeHandle {
                        closed: Arc::new(AtomicBool::new(false)),
                        sync_count: self.sync_count.clone(),
                        shutdown_count: self.shutdown_count.clone(),
                    })
                }
                SpawnOutcome::HardError => Err("transient dbus error".to_string()),
            }
        }
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    #[test]
    fn registers_immediately_when_watcher_already_running() {
        let coordinator = Arc::new(TrayCoordinator::new());
        let backend = FakeBackend::new(vec![SpawnOutcome::Online]);
        let spawns = backend.spawn_count.clone();
        let shutdowns = backend.shutdown_count.clone();

        let c = coordinator.clone();
        let join = thread::spawn(move || run_tray_supervisor(backend, c, FAST_POLICY));

        assert!(wait_until(Duration::from_millis(200), || {
            spawns.load(Ordering::SeqCst) == 1
                && coordinator.state.lock().unwrap().phase == WatcherPhase::Online
        }));

        coordinator.request_shutdown();
        join.join().unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn waits_for_waybar_after_reboot_and_registers_on_watcher_online() {
        let coordinator = Arc::new(TrayCoordinator::new());
        let backend = FakeBackend::new(vec![SpawnOutcome::InitialServiceUnknown]);
        let spawns = backend.spawn_count.clone();
        let syncs = backend.sync_count.clone();

        // Give plenty of reconcile margin so NameOwnerChanged arrives before any respawn
        const SLOW_RECONCILE: SupervisorPolicy = SupervisorPolicy {
            initial_reconcile_delays: &[Duration::from_secs(5)],
            ..FAST_POLICY
        };

        let c = coordinator.clone();
        let join = thread::spawn(move || run_tray_supervisor(backend, c, SLOW_RECONCILE));

        assert!(wait_until(Duration::from_millis(200), || {
            coordinator.state.lock().unwrap().phase == WatcherPhase::WaitingInitialWatcher
        }));

        // Simulate Waybar launching later and acquiring org.kde.StatusNotifierWatcher
        coordinator.on_watcher_online();

        assert!(wait_until(Duration::from_millis(200), || {
            coordinator.state.lock().unwrap().phase == WatcherPhase::Online
                && syncs.load(Ordering::SeqCst) == 1
        }));
        // Handled purely via NameOwnerChanged without needing to recreate the handle
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        coordinator.request_shutdown();
        join.join().unwrap();
    }

    #[test]
    fn reconciles_missed_signal_race_during_initial_spawn() {
        let coordinator = Arc::new(TrayCoordinator::new());
        // First spawn hits ServiceUnknown (and misses signal), second reconcile finds watcher online
        let backend = FakeBackend::new(vec![
            SpawnOutcome::InitialServiceUnknown,
            SpawnOutcome::Online,
        ]);
        let spawns = backend.spawn_count.clone();
        let shutdowns = backend.shutdown_count.clone();

        let c = coordinator.clone();
        let join = thread::spawn(move || run_tray_supervisor(backend, c, FAST_POLICY));

        assert!(wait_until(Duration::from_millis(300), || {
            spawns.load(Ordering::SeqCst) == 2
                && coordinator.state.lock().unwrap().phase == WatcherPhase::Online
        }));

        coordinator.request_shutdown();
        join.join().unwrap();
        assert_eq!(shutdowns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn retries_hard_spawn_errors_until_dbus_ready() {
        let coordinator = Arc::new(TrayCoordinator::new());
        let backend = FakeBackend::new(vec![
            SpawnOutcome::HardError,
            SpawnOutcome::HardError,
            SpawnOutcome::Online,
        ]);
        let spawns = backend.spawn_count.clone();

        let c = coordinator.clone();
        let join = thread::spawn(move || run_tray_supervisor(backend, c, FAST_POLICY));

        assert!(wait_until(Duration::from_millis(400), || {
            spawns.load(Ordering::SeqCst) == 3
                && coordinator.state.lock().unwrap().phase == WatcherPhase::Online
        }));

        coordinator.request_shutdown();
        join.join().unwrap();
    }

    #[test]
    fn survives_waybar_restart_without_respawning_and_recovers_from_reregistration_error() {
        let coordinator = Arc::new(TrayCoordinator::new());
        let backend = FakeBackend::new(vec![SpawnOutcome::Online, SpawnOutcome::Online]);
        let spawns = backend.spawn_count.clone();
        let syncs = backend.sync_count.clone();

        let c = coordinator.clone();
        let join = thread::spawn(move || run_tray_supervisor(backend, c, FAST_POLICY));

        assert!(wait_until(Duration::from_millis(200), || {
            coordinator.state.lock().unwrap().phase == WatcherPhase::Online
        }));

        // Waybar stops cleanly (OfflineReason::No) -> waits passively, does not respawn
        coordinator.on_watcher_offline(false);
        assert!(wait_until(Duration::from_millis(200), || {
            coordinator.state.lock().unwrap().phase == WatcherPhase::WatcherGone
        }));
        thread::sleep(Duration::from_millis(60));
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // Waybar restarts -> watcher_online fires and re-syncs daemon state
        coordinator.on_watcher_online();
        assert!(wait_until(Duration::from_millis(200), || {
            coordinator.state.lock().unwrap().phase == WatcherPhase::Online
                && syncs.load(Ordering::SeqCst) == 1
        }));
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // If a subsequent re-registration fails transiently (OfflineReason::Error), supervisor recreates handle
        coordinator.on_watcher_offline(true);
        assert!(wait_until(Duration::from_millis(300), || {
            spawns.load(Ordering::SeqCst) == 2
                && coordinator.state.lock().unwrap().phase == WatcherPhase::Online
        }));

        coordinator.request_shutdown();
        join.join().unwrap();
    }

    #[test]
    fn tray_menu_quit_item_sets_signal_and_wakes_pipe() {
        let (read_fd, write_fd) = make_nonblocking_pipe().unwrap();
        let quit_signal = Arc::new(QuitSignal::new(Some(write_fd)));
        let coordinator = Arc::new(TrayCoordinator::new());
        let mut tray = ZetaTray {
            client: TrayClient::new(PathBuf::from("/nonexistent/zeta-test.sock")),
            input_mode: InputMode::StreamReplace,
            semantic_enabled: true,
            semantic_apply_mode: SemanticApplyMode::Suggest,
            llm_profile: "local".to_string(),
            icons: Vec::new(),
            coordinator,
            quit_signal: quit_signal.clone(),
        };

        let mut items = tray.menu();
        let quit_item = items.pop().expect("tray menu should not be empty");
        match quit_item {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "退出 Zeta");
                assert!(!quit_signal.is_requested());
                (item.activate)(&mut tray);
                assert!(quit_signal.is_requested());
            }
            _ => panic!("last tray menu item should be the Quit StandardItem"),
        }

        let mut buf = [0u8; 4];
        let n = unsafe {
            libc::read(
                read_fd.as_raw_fd(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
            )
        };
        assert_eq!(n, 1);
        assert_eq!(buf[0], 1);
    }
}
