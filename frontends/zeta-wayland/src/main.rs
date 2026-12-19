mod client;
mod popup;
mod tray;
mod wayland;

use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use wayland_client::Connection;
use zeta_core::ZetaConfig;

use crate::client::PushSubscriber;
use crate::wayland::WaylandImeState;

#[derive(Parser, Debug)]
#[command(
    name = "zeta-wayland",
    about = "Standalone native Wayland IME frontend for Zeta (zwp_input_method_v2, zero Fcitx5)"
)]
struct Args {
    /// Optional config.toml path (used to locate zeta-daemon socket)
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Override zeta-daemon Unix socket path
    #[arg(short, long)]
    socket: Option<PathBuf>,
    /// Optional theme.toml path for floating capsule styling
    #[arg(short, long)]
    theme: Option<PathBuf>,
    /// Print Wayland protocol & theme diagnostics and exit without claiming the seat
    #[arg(long)]
    check: bool,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "zeta_wayland=info".into()),
        )
        .init();

    let args = Args::parse();
    let config = ZetaConfig::load_or_default(args.config.as_deref())?;
    let socket_path = args.socket.unwrap_or_else(|| config.resolved_socket_path());

    let conn = Connection::connect_to_env().context("connecting to Wayland display")?;
    let mut event_queue = conn.new_event_queue();
    let qh = event_queue.handle();

    let session_id = format!("wayland-{}", std::process::id());
    let mut state = WaylandImeState::new(
        conn.clone(),
        session_id.clone(),
        socket_path.clone(),
        args.theme,
    );

    let display = conn.display();
    display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("Wayland initial registry roundtrip")?;

    if args.check {
        println!("=== zeta-wayland preflight check ===");
        println!("  wl_seat:                     {}", state.seat.is_some());
        println!(
            "  wl_compositor:               {}",
            state.compositor.is_some()
        );
        println!("  wl_shm:                      {}", state.shm.is_some());
        println!(
            "  wp_viewporter:               {}",
            state.viewporter.is_some()
        );
        println!(
            "  wp_fractional_scale_v1:      {}",
            state.fractional_scale_mgr.is_some()
        );
        println!(
            "  zwp_input_method_manager_v2: {}",
            state.im_manager.is_some()
        );
        println!(
            "  zwp_virtual_keyboard_v1:     {}",
            state.vk_manager.is_some()
        );
        println!("  daemon socket:               {}", socket_path.display());
        println!(
            "  popup theme:                 preset={} font='{}' {}pt radius={}px",
            state.popup.theme.preset,
            state.popup.theme.font_family,
            state.popup.theme.font_size,
            state.popup.theme.border_radius
        );
        if state.seat.is_none()
            || state.compositor.is_none()
            || state.shm.is_none()
            || state.im_manager.is_none()
            || state.vk_manager.is_none()
        {
            anyhow::bail!("missing required Wayland IME globals");
        }
        return Ok(());
    }

    state.bind_ime_objects(&qh)?;
    event_queue
        .roundtrip(&mut state)
        .context("binding Wayland input-method-v2 and virtual-keyboard-v1")?;

    state.dispatch_im(false);
    if state.should_exit {
        anyhow::bail!("Wayland seat already claimed by another IME (stop fcitx5 first)");
    }

    let tray_handle = tray::spawn_waybar_tray(socket_path.clone());
    let tray_quit_fd = tray_handle.as_ref().and_then(|h| h.quit_fd());
    let subscriber = PushSubscriber::spawn(socket_path.clone(), session_id.clone())?;
    let push_fd = subscriber.wake_fd();
    let mut last_theme_check = Instant::now();

    tracing::info!(
        session = %session_id,
        socket = %socket_path.display(),
        theme = %state.popup.theme.preset,
        "zeta-wayland active (zwp_input_method_v2 + zero-polling push)"
    );

    loop {
        if state.should_exit || tray_handle.as_ref().is_some_and(|h| h.quit_requested()) {
            break;
        }

        // Flush pending Wayland requests before polling
        let _ = event_queue.flush();

        // Prepare non-blocking Wayland read guard (falls back to immediate dispatch if events queued)
        let read_guard = match event_queue.prepare_read() {
            Some(g) => g,
            None => {
                event_queue.dispatch_pending(&mut state)?;
                state.dispatch_im(false);
                continue;
            }
        };

        let wl_fd = read_guard.connection_fd().as_raw_fd();
        let timeout_ms = compute_poll_timeout_ms(&state, last_theme_check);

        let mut fds = [
            libc::pollfd {
                fd: wl_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: push_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: state.voice_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: tray_quit_fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            drop(read_guard);
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }

        if (fds[0].revents & libc::POLLIN) != 0 {
            match read_guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(ref io))
                    if io.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => {
                    tracing::error!(error = %e, "Wayland display read error");
                    break;
                }
            }
        } else {
            drop(read_guard);
        }

        if (fds[3].revents & libc::POLLIN) != 0
            || tray_handle.as_ref().is_some_and(|h| h.quit_requested())
        {
            tracing::info!("shutting down zeta-wayland on user request");
            break;
        }

        if (fds[0].revents & (libc::POLLERR | libc::POLLHUP)) != 0 {
            tracing::info!("Wayland display disconnected");
            break;
        }

        event_queue.dispatch_pending(&mut state)?;
        state.dispatch_im(false);

        if (fds[1].revents & libc::POLLIN) != 0 {
            for pushed in subscriber.drain() {
                state.handle_push_response(pushed, &qh);
            }
        }

        if fds[2].revents != 0 {
            state.receive_voice(&qh);
        }
        state.handle_timers(&qh);

        if last_theme_check.elapsed() >= Duration::from_secs(2) {
            last_theme_check = Instant::now();
            let _ = state.popup.maybe_reload_theme();
        }
    }

    state.cleanup();
    let _ = state.client.request(&zeta_protocol::DaemonRequest::CloseSession {
        session_id: state.session_id.clone(),
    });
    drop(tray_handle);
    Ok(())
}

fn compute_poll_timeout_ms(state: &WaylandImeState, last_theme_check: Instant) -> libc::c_int {
    let now = Instant::now();
    let theme_deadline = last_theme_check + Duration::from_secs(2);
    let mut earliest = theme_deadline;
    if let Some(d) = state.next_timer_deadline() {
        earliest = earliest.min(d);
    }
    let rem = earliest.saturating_duration_since(now);
    (rem.as_millis() as i64).clamp(1, 2000) as libc::c_int
}
