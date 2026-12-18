mod voice;
use std::collections::HashSet;
use std::os::unix::io::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::KeyState;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_keyboard_grab_v2::{
    self, ZwpInputMethodKeyboardGrabV2,
};
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_manager_v2::ZwpInputMethodManagerV2;
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_v2::{
    self, ZwpInputMethodV2,
};
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_popup_surface_v2::{
    self, ZwpInputPopupSurfaceV2,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use xkbcommon::xkb;
use zeta_core::{EngineAction, KeyModifiers, TabPickerLayout, keysym};
use zeta_protocol::{DaemonRequest, DaemonResponse};

use crate::client::DaemonClient;
use crate::popup::{PopupContent, PopupRenderer};

const EVDEV_KEY_BACKSPACE: u32 = 14;

#[derive(Debug, Default, Clone)]
struct PendingImState {
    active: bool,
    surrounding_text: String,
    surrounding_cursor: usize,
    surrounding_anchor: usize,
    has_surrounding: bool,
    is_password: bool,
}

#[derive(Debug, Clone)]
struct RepeatState {
    keycode: u32,
    next_fire: Instant,
    interval: Duration,
}

pub struct WaylandImeState {
    pub conn: Connection,
    pub session_id: String,
    pub client: DaemonClient,
    voice: voice::Voice,
    voice_socket: PathBuf,
    voice_keys: HashSet<u32>,
    pub popup: PopupRenderer,
    pub should_exit: bool,

    // Bound Wayland globals
    pub seat: Option<WlSeat>,
    pub compositor: Option<WlCompositor>,
    pub shm: Option<WlShm>,
    pub viewporter: Option<WpViewporter>,
    pub fractional_scale_mgr: Option<WpFractionalScaleManagerV1>,
    pub im_manager: Option<ZwpInputMethodManagerV2>,
    pub vk_manager: Option<ZwpVirtualKeyboardManagerV1>,

    // Active protocol objects
    pub im: Option<ZwpInputMethodV2>,
    pub grab: Option<ZwpInputMethodKeyboardGrabV2>,
    pub vk: Option<ZwpVirtualKeyboardV1>,

    // Double-buffered input-method-v2 state
    pending: PendingImState,
    active: bool,
    serial: u32,
    surrounding_before: Option<String>,
    has_active_preedit: bool,
    is_password: bool,
    last_mode_badge: String,
    last_revision: u64,

    // XKB & key forwarding state
    xkb_ctx: xkb::Context,
    xkb_state: Option<xkb::State>,
    vk_mods: (u32, u32, u32, u32),
    grabbed_keys: HashSet<u32>,
    repeat_rate: i32,
    repeat_delay_ms: i32,
    active_repeat: Option<RepeatState>,
    started_at: Instant,
}

impl WaylandImeState {
    pub fn new(
        conn: Connection,
        session_id: String,
        socket_path: PathBuf,
        theme_path: Option<PathBuf>,
    ) -> Self {
        Self {
            conn,
            session_id,
            voice: voice::Voice::default(),
            voice_socket: socket_path.clone(),
            voice_keys: HashSet::new(),
            client: DaemonClient::new(socket_path),
            popup: PopupRenderer::new(theme_path),
            should_exit: false,
            seat: None,
            compositor: None,
            shm: None,
            viewporter: None,
            fractional_scale_mgr: None,
            im_manager: None,
            vk_manager: None,
            im: None,
            grab: None,
            vk: None,
            pending: PendingImState::default(),
            active: false,
            serial: 0,
            surrounding_before: None,
            has_active_preedit: false,
            is_password: false,
            last_mode_badge: "流".to_string(),
            last_revision: 0,
            xkb_ctx: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            vk_mods: (0, 0, 0, 0),
            grabbed_keys: HashSet::new(),
            repeat_rate: 25,
            repeat_delay_ms: 400,
            active_repeat: None,
            started_at: Instant::now(),
        }
    }

    /// Binds `zwp_input_method_v2`, `zwp_input_method_keyboard_grab_v2`, and `zwp_virtual_keyboard_v1`
    /// once registry globals are available.
    pub fn bind_ime_objects(&mut self, qh: &QueueHandle<Self>) -> anyhow::Result<()> {
        let seat = self
            .seat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("compositor did not advertise wl_seat"))?;
        let im_mgr = self.im_manager.as_ref().ok_or_else(|| {
            anyhow::anyhow!("compositor does not support zwp_input_method_manager_v2")
        })?;
        let vk_mgr = self.vk_manager.as_ref().ok_or_else(|| {
            anyhow::anyhow!("compositor does not support zwp_virtual_keyboard_manager_v1")
        })?;
        if self.compositor.is_none() || self.shm.is_none() {
            anyhow::bail!("compositor missing wl_compositor or wl_shm");
        }

        let im = im_mgr.get_input_method(seat, qh, ());
        let grab = im.grab_keyboard(qh, ());
        let vk = vk_mgr.create_virtual_keyboard(seat, qh, ());

        self.im = Some(im);
        self.grab = Some(grab);
        self.vk = Some(vk);
        Ok(())
    }

    pub fn cleanup(&mut self) {
        self.hide_popup();
        if self.active && self.has_active_preedit {
            if let Some(ref im) = self.im {
                im.set_preedit_string(String::new(), 0, 0);
                im.commit(self.serial);
            }
            self.has_active_preedit = false;
        }
        if let Some(grab) = self.grab.take() {
            grab.release();
        }
        if let Some(im) = self.im.take() {
            im.destroy();
        }
        if let Some(vk) = self.vk.take() {
            vk.destroy();
        }
        let _ = self.conn.flush();
    }

    pub fn next_timer_deadline(&self) -> Option<Instant> {
        let mut earliest = self.voice.expires.into_iter()
            .chain(self.voice.start_at)
            .chain(self.voice.popup_deadline)
            .chain(self.voice.animation_at)
            .min();
        if let Some(ref rep) = self.active_repeat {
            earliest = Some(earliest.map_or(rep.next_fire, |t| t.min(rep.next_fire)));
        }
        if let Some(hide_at) = self.popup.hide_deadline {
            earliest = Some(match earliest {
                Some(e) => e.min(hide_at),
                None => hide_at,
            });
        }
        earliest
    }

    pub fn handle_timers(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        self.voice_timer(now, qh);
        if self.voice.expires.is_some_and(|at| now >= at) {
            self.cancel_voice();
        }

        if let Some(hide_at) = self.popup.hide_deadline {
            if now >= hide_at {
                self.hide_popup();
            }
        }

        if let Some(mut rep) = self.active_repeat.clone() {
            if now >= rep.next_fire {
                rep.next_fire = now + rep.interval;
                self.active_repeat = Some(rep.clone());
                let ts = self.started_at.elapsed().as_millis() as u32;
                self.process_key_press(rep.keycode, ts, true, qh);
            }
        }
    }

    pub fn handle_push_response(&mut self, resp: DaemonResponse, qh: &QueueHandle<Self>) {
        if let DaemonResponse::VoiceSettings { config } = resp {
            if self.voice.config != config {
                self.cancel_voice();
                self.voice.config = config;
            }
            return;
        }
        if !self.active || self.is_password {
            return;
        }
        match resp {
            DaemonResponse::AsyncUpdate {
                revision,
                preedit,
                candidates,
                selected_index,
                mode_badge,
            } => {
                if revision != self.last_revision {
                    return;
                }
                self.last_mode_badge = short_badge(&mode_badge);
                self.commit_preedit(&preedit, preedit.len());
                if candidates.is_empty() && preedit.is_empty() {
                    self.hide_popup();
                } else {
                    self.show_popup(
                        &PopupContent::Candidates {
                            preedit,
                            candidates,
                            selected_index,
                            page_label: None,
                            show_page_keys: false,
                            grid: false,
                        },
                        qh,
                    );
                }
            }
            DaemonResponse::SemanticHint {
                revision,
                hint,
                ..
            } => {
                if revision != self.last_revision || hint.is_empty() {
                    return;
                }
                let content = PopupContent::from_hint(&hint, true);
                self.show_popup(&content, qh);
            }
            DaemonResponse::AsyncCommit {
                revision,
                text,
                delete_before_chars,
                expected_suffix,
                hint,
                ..
            } => {
                if revision != self.last_revision {
                    return;
                }
                if !expected_suffix.is_empty() {
                    if let Some(ref sb) = self.surrounding_before {
                        if !sb.ends_with(&expected_suffix) {
                            return;
                        }
                    }
                }
                self.apply_delete_and_commit(delete_before_chars, &text);
                if let Some(h) = hint.filter(|s| !s.is_empty()) {
                    let content = PopupContent::from_hint(&h, false);
                    self.show_popup(&content, qh);
                } else {
                    self.hide_popup();
                }
            }
            _ => {}
        }
    }

    fn commit_preedit(&mut self, preedit: &str, cursor: usize) {
        if let Some(im) = &self.im {
            let c = cursor.min(preedit.len()) as i32;
            im.set_preedit_string(preedit.to_owned(), c, c);
            im.commit(self.serial);
            self.has_active_preedit = !preedit.is_empty();
        }
    }

    fn hide_popup(&mut self) {
        if self.popup.is_visible() {
            self.popup.hide();
            let _ = self.conn.flush();
        }
    }

    fn show_popup(&mut self, content: &PopupContent, qh: &QueueHandle<Self>) {
        if let (Some(comp), Some(shm), Some(im)) = (&self.compositor, &self.shm, &self.im) {
            self.popup.show(
                content,
                comp,
                shm,
                im,
                self.viewporter.as_ref(),
                self.fractional_scale_mgr.as_ref(),
                qh,
            );
            let _ = self.conn.flush();
        }
    }

    fn handle_preferred_scale(&mut self, scale_120: u32, qh: &QueueHandle<Self>) {
        if scale_120 == 0 || scale_120 == self.popup.scale_120 {
            return;
        }
        tracing::debug!(
            old_scale = self.popup.scale_120,
            new_scale = scale_120,
            factor = format!("{:.3}", scale_120 as f64 / 120.0),
            "popup fractional scale updated"
        );
        self.popup.scale_120 = scale_120;
        if self.popup.is_visible() {
            if let Some(content) = self.popup.last_content.clone() {
                self.show_popup(&content, qh);
            }
        }
    }

    fn current_modifiers(&self) -> KeyModifiers {
        let Some(ref st) = self.xkb_state else {
            return KeyModifiers::none();
        };
        KeyModifiers {
            shift: st.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE),
            ctrl: st.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE),
            alt: st.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE),
            super_key: st.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE),
        }
    }

    fn keyval_for_evdev(&self, evdev_key: u32) -> u32 {
        let Some(ref st) = self.xkb_state else {
            return 0;
        };
        st.key_get_one_sym(xkb::Keycode::new(evdev_key + 8)).raw()
    }

    fn key_repeats(&self, evdev_key: u32) -> bool {
        let Some(ref st) = self.xkb_state else {
            return false;
        };
        st.get_keymap().key_repeats(xkb::Keycode::new(evdev_key + 8))
    }

    fn forward_key(&self, time: u32, evdev_key: u32, pressed: bool) {
        if let Some(ref vk) = self.vk {
            vk.key(
                time,
                evdev_key,
                if pressed {
                    KeyState::Pressed as u32
                } else {
                    KeyState::Released as u32
                },
            );
        }
    }

    fn apply_delete_and_commit(&mut self, delete_before_chars: usize, text: &str) {
        let Some(ref im) = self.im else {
            return;
        };

        let (depressed, latched, locked, group) = self.vk_mods;
        let cleared_mods = delete_before_chars > 0 && (depressed != 0 || latched != 0);

        if delete_before_chars > 0 {
            if cleared_mods {
                tracing::info!(
                    serial = self.serial,
                    delete_before_chars,
                    text_chars = text.chars().count(),
                    vk_mods_depressed = depressed,
                    method = "virtual_keyboard_backspace",
                    "apply_delete_and_commit (with modifier clear)"
                );
            } else {
                tracing::debug!(
                    serial = self.serial,
                    delete_before_chars,
                    text_bytes = text.len(),
                    vk_mods_depressed = depressed,
                    method = "virtual_keyboard_backspace",
                    "apply_delete_and_commit"
                );
            }

            // Use universal virtual-keyboard Backspace * N rather than `delete_surrounding_text`:
            // Chromium/Electron's `zwp_text_input_v3` silently rejects `delete_surrounding_text`
            // whenever its asynchronous SurroundingTextTracker lags wl_keyboard input or CJK byte offsets,
            // and terminals like Kitty do not implement surrounding_text at all.
            // Temporarily clear depressed/latched modifiers (e.g. Alt during Alt+Backspace / Alt+Return)
            // and FLUSH + settle BEFORE sending Backspaces, and restore modifiers ONLY AFTER the
            // client has finished processing all Backspaces and `im.commit_string`.
            if cleared_mods {
                if let Some(ref vk) = self.vk {
                    vk.modifiers(0, 0, locked, group);
                }
                let _ = self.conn.flush();
                std::thread::sleep(Duration::from_millis(3));
            }

            let ts = self.started_at.elapsed().as_millis() as u32;
            for i in 0..delete_before_chars {
                let t = ts.wrapping_add((i as u32) * 2);
                self.forward_key(t, EVDEV_KEY_BACKSPACE, true);
                self.forward_key(t.wrapping_add(1), EVDEV_KEY_BACKSPACE, false);
            }

            let _ = self.conn.flush();
            if !text.is_empty() || cleared_mods {
                let pace_ms = if cleared_mods {
                    (18 + (delete_before_chars as u64) * 2).min(40)
                } else {
                    (12 + (delete_before_chars as u64)).min(28)
                };
                std::thread::sleep(Duration::from_millis(pace_ms));
            }
            if let Some(ref mut cur_sb) = self.surrounding_before {
                for _ in 0..delete_before_chars {
                    cur_sb.pop();
                }
                cur_sb.push_str(text);
            }
        } else if let Some(ref mut cur_sb) = self.surrounding_before {
            cur_sb.push_str(text);
        }

        // Only clear preedit if we actually had one active (avoids spurious composition churn in Chromium)
        if self.has_active_preedit {
            im.set_preedit_string(String::new(), 0, 0);
            self.has_active_preedit = false;
        }
        if !text.is_empty() {
            im.commit_string(text.to_string());
        }
        im.commit(self.serial);
        let _ = self.conn.flush();

        if cleared_mods {
            if let Some(ref vk) = self.vk {
                vk.modifiers(depressed, latched, locked, group);
            }
            let _ = self.conn.flush();
        }
    }

    fn process_key_press(
        &mut self,
        evdev_key: u32,
        time: u32,
        is_repeat: bool,
        qh: &QueueHandle<Self>,
    ) {
        // When no text input field is focused, or compositor hasn't activated us, pass straight through
        if !self.active {
            self.forward_key(time, evdev_key, true);
            return;
        }

        let keyval = self.keyval_for_evdev(evdev_key);
        if keyval == 0 {
            self.forward_key(time, evdev_key, true);
            return;
        }

        // Bare modifier keydowns: ALWAYS forward to virtual keyboard, never dismiss popups or hints!
        if keysym::is_modifier(keyval) {
            self.forward_key(time, evdev_key, true);
            return;
        }

        let modifiers = self.current_modifiers();

        // Hardware-level privacy fast-path: password fields never even read surrounding_before
        let req = DaemonRequest::KeyEvent {
            session_id: self.session_id.clone(),
            keyval,
            modifiers,
            surrounding_before: if self.is_password {
                None
            } else {
                self.surrounding_before.clone()
            },
            app_class: None,
            app_title: None,
            is_password: self.is_password,
        };

        let Some(DaemonResponse::Action { action }) = self.client.request(&req) else {
            // Daemon unreachable -> fail open cleanly!
            self.forward_key(time, evdev_key, true);
            return;
        };

        match action {
            EngineAction::PassThrough {
                mode_badge,
                llm_trigger,
                semantic_trigger,
            } => {
                if !mode_badge.is_empty() {
                    self.last_mode_badge = short_badge(&mode_badge);
                }
                if let Some(ref t) = llm_trigger {
                    self.last_revision = t.revision;
                }
                if let Some(ref st) = semantic_trigger {
                    self.last_revision = st.revision;
                }
                if self.popup.is_visible() {
                    self.hide_popup();
                }
                // Update local surrounding cache for passed-through ASCII/Backspace/Return so rapid
                // StreamReplace commits & rehydration stay exact even before client echoes `surrounding_text`.
                if !self.is_password && !modifiers.has_non_shift() {
                    if keyval == keysym::BACKSPACE {
                        if let Some(ref mut sb) = self.surrounding_before {
                            sb.pop();
                        }
                    } else if keyval == keysym::RETURN || keyval == keysym::KP_ENTER {
                        if let Some(ref mut sb) = self.surrounding_before {
                            sb.push('\n');
                        }
                    } else if matches!(
                        keyval,
                        keysym::LEFT
                            | keysym::RIGHT
                            | keysym::UP
                            | keysym::DOWN
                            | keysym::HOME
                            | keysym::END
                            | keysym::DELETE
                    ) {
                        self.surrounding_before = None;
                    } else if (0x20..=0x7e).contains(&keyval) {
                        if let Some(ch) = char::from_u32(keyval) {
                            if let Some(ref mut sb) = self.surrounding_before {
                                sb.push(ch);
                            }
                        }
                    }
                }
                self.forward_key(time, evdev_key, true);
            }
            EngineAction::UpdatePreedit {
                revision,
                preedit,
                cursor,
                candidates,
                selected_index,
                mode_badge,
                hint,
                ..
            } => {
                if !is_repeat {
                    self.grabbed_keys.insert(evdev_key);
                }
                self.last_revision = revision;
                self.last_mode_badge = short_badge(&mode_badge);

                if !preedit.is_empty() || self.has_active_preedit {
                    self.commit_preedit(&preedit, cursor);
                }
                if preedit.is_empty() && candidates.is_empty() {
                    self.hide_popup();
                } else {
                    let (page_label, show_page_keys) = extract_page_info(hint.as_deref());
                    let grid = preedit.is_empty()
                        && self.popup.theme.tab_picker_layout == TabPickerLayout::Grid;
                    self.show_popup(
                        &PopupContent::Candidates {
                            preedit,
                            candidates,
                            selected_index,
                            page_label,
                            show_page_keys,
                            grid,
                        },
                        qh,
                    );
                }
            }
            EngineAction::Commit {
                text,
                delete_before_chars,
                mode_badge,
                hint,
                candidates,
                selected_index,
                semantic_trigger,
                ..
            } => {
                if !is_repeat {
                    self.grabbed_keys.insert(evdev_key);
                }
                if let Some(ref st) = semantic_trigger {
                    self.last_revision = st.revision;
                }
                self.last_mode_badge = short_badge(&mode_badge);
                self.apply_delete_and_commit(delete_before_chars, &text);

                if !candidates.is_empty() {
                    let (page_label, show_page_keys) = extract_page_info(hint.as_deref());
                    self.show_popup(
                        &PopupContent::Candidates {
                            preedit: String::new(),
                            candidates,
                            selected_index,
                            page_label,
                            show_page_keys,
                            grid: self.popup.theme.tab_picker_layout == TabPickerLayout::Grid,
                        },
                        qh,
                    );
                } else if let Some(h) = hint.filter(|s| !s.is_empty()) {
                    let content = PopupContent::from_hint(&h, false);
                    self.show_popup(&content, qh);
                } else {
                    self.hide_popup();
                }
            }
        }
    }

    fn handle_key_event(
        &mut self,
        time: u32,
        evdev_key: u32,
        state: WEnum<KeyState>,
        qh: &QueueHandle<Self>,
    ) {
        match state {
            WEnum::Value(KeyState::Pressed) => {
                if self.voice_keys.contains(&evdev_key) || self.voice_press(evdev_key, time, qh) {
                    self.voice_keys.insert(evdev_key);
                    return;
                }
                self.process_key_press(evdev_key, time, false, qh);
                if !self.popup.is_visible() {
                    self.show_voice(qh);
                }
                if self.repeat_rate > 0 && self.key_repeats(evdev_key) {
                    let delay = Duration::from_millis(self.repeat_delay_ms.max(100) as u64);
                    let interval = Duration::from_millis((1000 / self.repeat_rate.max(1)) as u64);
                    self.active_repeat = Some(RepeatState {
                        keycode: evdev_key,
                        next_fire: Instant::now() + delay,
                        interval,
                    });
                }
            }
            WEnum::Value(KeyState::Released) => {
                self.voice_release(evdev_key, qh);
                if self.voice_keys.remove(&evdev_key) {
                    return;
                }
                if self
                    .active_repeat
                    .as_ref()
                    .is_some_and(|r| r.keycode == evdev_key)
                {
                    self.active_repeat = None;
                }
                if self.grabbed_keys.remove(&evdev_key) {
                    // Swallow release of consumed keys to prevent orphan releases
                    return;
                }
                self.forward_key(time, evdev_key, false);
            }
            _ => {}
        }
    }
}

fn extract_page_info(hint: Option<&str>) -> (Option<String>, bool) {
    let Some(h) = hint else {
        return (None, false);
    };
    if let (Some(start), Some(end)) = (h.find('第'), h.find('页')) {
        if end > start {
            let page_num = &h[start + '第'.len_utf8()..end];
            let multi_page = !page_num.ends_with("/1");
            return (Some(page_num.to_string()), multi_page);
        }
    }
    (None, false)
}

fn short_badge(badge: &str) -> String {
    if badge.contains("语义") {
        "语义".to_string()
    } else if badge.contains("隐私") {
        "隐私".to_string()
    } else if badge.contains("·半") {
        "半".to_string()
    } else if badge.starts_with("流") {
        "流".to_string()
    } else if badge.is_empty() {
        "Zeta".to_string()
    } else {
        badge.to_string()
    }
}

fn read_keymap_fd(fd: &OwnedFd, size: usize) -> Option<String> {
    if size == 0 {
        return None;
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) };
    let trimmed = match slice.iter().position(|&b| b == 0) {
        Some(nul) => &slice[..nul],
        None => slice,
    };
    let s = String::from_utf8_lossy(trimmed).into_owned();
    unsafe {
        libc::munmap(ptr, size);
    }
    Some(s)
}

fn extract_utf8_prefix(text: &str, byte_pos: usize) -> String {
    let mut end = byte_pos.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

// =========================================================================
// Wayland Protocol Dispatch Implementations
// =========================================================================

impl Dispatch<WlRegistry, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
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
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor =
                        Some(registry.bind::<WlCompositor, _, _>(name, version.min(5), qh, ()));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(registry.bind::<WlShm, _, _>(name, 1, qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_scale_mgr.is_none() => {
                    state.fractional_scale_mgr = Some(
                        registry.bind::<WpFractionalScaleManagerV1, _, _>(name, 1, qh, ()),
                    );
                }
                "zwp_input_method_manager_v2" if state.im_manager.is_none() => {
                    state.im_manager =
                        Some(registry.bind::<ZwpInputMethodManagerV2, _, _>(name, 1, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vk_manager.is_none() => {
                    state.vk_manager =
                        Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => {
                state.voice_changed_context(true);
                state.pending.active = true;
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.voice_changed_context(true);
                state.voice_keys.clear();
                state.pending.active = false;
                state.pending.has_surrounding = false;
                state.pending.surrounding_text.clear();
                state.pending.is_password = false;
            }
            zwp_input_method_v2::Event::SurroundingText { text, cursor, anchor } => {
                if state.pending.surrounding_text != text
                    || state.pending.surrounding_cursor != cursor as usize
                    || state.pending.surrounding_anchor != anchor as usize
                {
                    state.voice_changed_context(false);
                }
                state.pending.surrounding_text = text;
                state.pending.surrounding_cursor = cursor as usize;
                state.pending.surrounding_anchor = anchor as usize;
                state.pending.has_surrounding = true;
            }
            zwp_input_method_v2::Event::ContentType { purpose, hint } => {
                state.pending.is_password = matches!(
                    purpose,
                    WEnum::Value(ContentPurpose::Password | ContentPurpose::Pin)
                ) || u32::from(hint) & (ContentHint::HiddenText | ContentHint::SensitiveData).bits() != 0;
                if state.pending.is_password {
                    state.cancel_voice();
                }
            }
            zwp_input_method_v2::Event::Done => {
                state.serial = state.serial.wrapping_add(1);
                let was_active = state.active;
                state.active = state.pending.active;
                state.is_password = state.pending.is_password;
                if state.is_password {
                    state.cancel_voice();
                }
                state.surrounding_before = if state.pending.has_surrounding {
                    Some(extract_utf8_prefix(
                        &state.pending.surrounding_text,
                        state.pending.surrounding_cursor,
                    ))
                } else {
                    None
                };
                tracing::debug!(
                    serial = state.serial,
                    active = state.active,
                    has_surrounding = state.pending.has_surrounding,
                    surr_bytes = state.pending.surrounding_text.len(),
                    surr_cursor = state.pending.surrounding_cursor,
                    sb_chars = state.surrounding_before.as_ref().map(|s| s.chars().count()).unwrap_or(0),
                    "im_v2::Done"
                );

                if state.active && !was_active {
                    state.has_active_preedit = false;
                    state.prepare_voice_popup();
                    let _ = state.client.request(&DaemonRequest::FocusIn {
                        session_id: state.session_id.clone(),
                        app_class: String::new(),
                        app_title: String::new(),
                        is_password: state.is_password,
                    });
                } else if !state.active && was_active {
                    state.has_active_preedit = false;
                    state.active_repeat = None;
                    state.grabbed_keys.clear();
                    state.hide_popup();
                    let _ = state.client.request(&DaemonRequest::Reset {
                        session_id: state.session_id.clone(),
                    });
                } else if state.active && state.voice.popup_deadline.take().is_some() {
                    state.show_voice(qh);
                }
            }
            zwp_input_method_v2::Event::Unavailable => {
                tracing::error!(
                    "zwp_input_method_v2 unavailable: another IME (e.g. fcitx5) already owns this Wayland seat!"
                );
                state.should_exit = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Keymap { format, fd, size } => {
                let raw_fmt: u32 = format.into();
                if let Some(ref vk) = state.vk {
                    vk.keymap(raw_fmt, fd.as_fd(), size);
                }
                if let Some(keymap_str) = read_keymap_fd(&fd, size as usize) {
                    if let Some(km) = xkb::Keymap::new_from_string(
                        &state.xkb_ctx,
                        keymap_str,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    ) {
                        state.xkb_state = Some(xkb::State::new(&km));
                        tracing::debug!("loaded XKB keymap ({size} bytes)");
                    }
                }
            }
            zwp_input_method_keyboard_grab_v2::Event::Key {
                time,
                key,
                state: key_state,
                ..
            } => {
                state.handle_key_event(time, key, key_state, qh);
            }
            zwp_input_method_keyboard_grab_v2::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                // Keep the actual XKB state for shortcut matching. Only defer
                // forwarding to the application while a lone modifier is armed.
                state.vk_mods = (mods_depressed, mods_latched, mods_locked, group);
                if let Some(ref mut xkb_st) = state.xkb_state {
                    xkb_st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                if state.voice.modifier.is_none() && let Some(ref vk) = state.vk {
                    vk.modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            zwp_input_method_keyboard_grab_v2::Event::RepeatInfo { rate, delay } => {
                state.repeat_rate = rate;
                state.repeat_delay_ms = delay;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for WaylandImeState {
    fn event(
        _: &mut Self,
        _: &ZwpInputPopupSurfaceV2,
        _: zwp_input_popup_surface_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Compositor handles cursor-rect positioning natively via input_popup_surface_v2.
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.handle_preferred_scale(scale, qh);
        }
    }
}

delegate_noop!(WaylandImeState: ignore WlSeat);
delegate_noop!(WaylandImeState: ignore WlCompositor);
delegate_noop!(WaylandImeState: ignore WlShm);
delegate_noop!(WaylandImeState: ignore WlShmPool);
delegate_noop!(WaylandImeState: ignore WlBuffer);
delegate_noop!(WaylandImeState: ignore WlSurface);
delegate_noop!(WaylandImeState: ignore WpViewporter);
delegate_noop!(WaylandImeState: ignore WpViewport);
delegate_noop!(WaylandImeState: ignore WpFractionalScaleManagerV1);
delegate_noop!(WaylandImeState: ignore ZwpInputMethodManagerV2);
delegate_noop!(WaylandImeState: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(WaylandImeState: ignore ZwpVirtualKeyboardV1);
