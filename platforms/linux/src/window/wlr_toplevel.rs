//! Generic wlroots Wayland window tracker using `zwlr_foreign_toplevel_manager_v1`.
//!
//! Covers wlroots-based compositors (River, Labwc, Wayfire, Cage, etc.) without any
//! compositor-specific IPC socket. Gracefully exits if the compositor does not advertise
//! `zwlr_foreign_toplevel_manager_v1`.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use zeta_types::WindowInfo;

const STATE_ACTIVATED: u32 = 2;

#[derive(Default, Clone)]
struct ToplevelEntry {
    app_id: String,
    title: String,
    activated: bool,
}

struct WlrState {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    toplevels: HashMap<u32, ToplevelEntry>,
    active_window: Arc<RwLock<WindowInfo>>,
    stopped: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WlrState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == ZwlrForeignToplevelManagerV1::interface().name
                && state.manager.is_none()
            {
                let mgr = registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                    name,
                    version.min(3),
                    qh,
                    (),
                );
                state.manager = Some(mgr);
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let id = toplevel.id().protocol_id();
                state.toplevels.insert(id, ToplevelEntry::default());
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.stopped = true;
            }
            _ => {}
        }
    }

    event_created_child!(WlrState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = proxy.id().protocol_id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                state.toplevels.entry(id).or_default().title = title;
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state.toplevels.entry(id).or_default().app_id = app_id;
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                let activated = raw.chunks_exact(4).any(|chunk| {
                    u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) == STATE_ACTIVATED
                });
                state.toplevels.entry(id).or_default().activated = activated;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(entry) = state.toplevels.get(&id) {
                    if entry.activated {
                        let mut guard = state.active_window.blocking_write();
                        guard.app_class = entry.app_id.clone();
                        guard.app_title = entry.title.clone();
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(&id);
                proxy.destroy();
            }
            _ => {}
        }
    }
}

/// Spawns a dedicated background thread watching `zwlr_foreign_toplevel_manager_v1` events.
pub fn spawn_wlr_toplevel_watcher(active_window: Arc<RwLock<WindowInfo>>) {
    let _ = std::thread::Builder::new()
        .name("zeta-wlr-tracker".into())
        .spawn(move || {
            let Ok(conn) = Connection::connect_to_env() else {
                tracing::debug!("Wayland display unavailable for zwlr_foreign_toplevel tracker");
                return;
            };
            let mut queue = conn.new_event_queue::<WlrState>();
            let qh = queue.handle();
            let display = conn.display();
            let _registry = display.get_registry(&qh, ());

            let mut state = WlrState {
                manager: None,
                toplevels: HashMap::new(),
                active_window,
                stopped: false,
            };

            if queue.roundtrip(&mut state).is_err() {
                return;
            }
            if state.manager.is_none() {
                tracing::debug!(
                    "compositor does not advertise zwlr_foreign_toplevel_manager_v1; relying on frontend metadata"
                );
                return;
            }
            tracing::info!("connected wlroots zwlr_foreign_toplevel_manager_v1 window watcher");
            // Second roundtrip populates initial toplevel list and active window.
            let _ = queue.roundtrip(&mut state);

            while !state.stopped {
                if queue.blocking_dispatch(&mut state).is_err() {
                    tracing::debug!("wlroots foreign toplevel watcher disconnected");
                    break;
                }
            }
        });
}
