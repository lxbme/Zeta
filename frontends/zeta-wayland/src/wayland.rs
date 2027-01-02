mod collection;
mod learning;
mod voice;
use std::collections::{HashMap, HashSet};
use std::os::unix::io::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::KeyState;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose,
};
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
use zeta_client::input::{InputClient, Push, VoiceStream};
use zeta_types::{
    KeyModifiers,
    input::{Keystroke, LogicalKey},
};

use std::os::unix::net::UnixStream;

use crate::popup::{PopupContent, PopupRenderer};

const EVDEV_KEY_BACKSPACE: u32 = 14;
const EVDEV_KEY_LEFT_ALT: u32 = 56;

use zeta_frontend::{
    Edit, EditorState as PendingImState, Effect, FieldChange, Panel, Session, voice::Voice,
};

#[derive(Debug, Clone)]
struct RepeatState {
    keycode: u32,
    next_fire: Instant,
    interval: Duration,
}

struct CommitTarget {
    before: String,
    from_preedit: bool,
}

impl CommitTarget {
    fn matches(&self, editor: &PendingImState) -> bool {
        editor.has_surrounding
            && editor.surrounding_cursor == editor.surrounding_anchor
            && editor.surrounding_text.get(..editor.surrounding_cursor) == Some(&self.before)
    }
}

pub struct WaylandImeState {
    pub conn: Connection,
    client: InputClient,
    voice: Voice,
    voice_stream: Option<VoiceStream<UnixStream>>,
    voice_popup_deadline: Option<Instant>,
    voice_animation_at: Option<Instant>,
    voice_frame: u8,
    voice_socket: PathBuf,
    voice_keys: HashSet<u32>,
    pub popup: PopupRenderer,
    pub should_exit: bool,

    // Bound Wayland globals
    pub seat: Option<WlSeat>,
    pub compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    outputs: HashMap<u32, OutputInfo>,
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
    im_queue: Option<wayland_client::EventQueue<Self>>,
    session: Session,
    strict_serial: bool,
    serial_before_commit: Option<u32>,
    pending: PendingImState,
    // Expected prefix after a replacement, independent of partial client echoes.
    post_commit: Option<CommitTarget>,
    surrounding_serial: u32,
    learning_receipt: Option<learning::Receipt>,
    collection: Option<collection::Collection>,
    serial: u32,

    // XKB & key forwarding state
    xkb_ctx: xkb::Context,
    xkb_state: Option<xkb::State>,
    vk_mods: (u32, u32, u32, u32),
    deferred_left_alt: Option<(u32, u32, u32, u32)>,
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
            voice: Voice::default(),
            voice_stream: None,
            voice_popup_deadline: None,
            voice_animation_at: None,
            voice_frame: 0,
            voice_socket: socket_path.clone(),
            voice_keys: HashSet::new(),
            client: InputClient::new(socket_path, session_id),
            popup: PopupRenderer::new(theme_path),
            should_exit: false,
            seat: None,
            compositor: None,
            subcompositor: None,
            outputs: HashMap::new(),
            shm: None,
            viewporter: None,
            fractional_scale_mgr: None,
            im_manager: None,
            vk_manager: None,
            im: None,
            grab: None,
            vk: None,
            im_queue: None,
            session: Session::default(),
            strict_serial: std::env::var_os("SWAYSOCK").is_some()
                && std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none(),
            serial_before_commit: None,
            pending: PendingImState::default(),
            post_commit: None,
            surrounding_serial: 0,
            learning_receipt: None,
            collection: None,
            serial: 0,
            xkb_ctx: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            vk_mods: (0, 0, 0, 0),
            deferred_left_alt: None,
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

        // A separate queue lets us receive done events during a key handler
        // without recursively processing the next key before this one commits.
        let queue = self.conn.new_event_queue();
        let im = im_mgr.get_input_method(seat, &queue.handle(), ());
        self.im_queue = Some(queue);
        let grab = im.grab_keyboard(qh, ());
        let vk = vk_mgr.create_virtual_keyboard(seat, qh, ());

        self.im = Some(im);
        self.grab = Some(grab);
        self.vk = Some(vk);
        Ok(())
    }

    pub fn cleanup(&mut self) {
        self.hide_popup();
        if self.session.field.active && self.session.field.has_preedit {
            if let Some(ref im) = self.im {
                im.set_preedit_string(String::new(), 0, 0);
                im.commit(self.serial);
            }
            self.session.field.has_preedit = false;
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
        let mut earliest = self
            .voice
            .deadline()
            .into_iter()
            .chain(self.voice_popup_deadline)
            .chain(self.voice_animation_at)
            .chain(self.learning_receipt.as_ref().map(|r| r.expires))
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
        if self
            .learning_receipt
            .as_ref()
            .is_some_and(|r| now >= r.expires)
        {
            self.learning_receipt = None;
        }
        self.voice_timer(now, qh);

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

    pub fn close_session(&mut self) {
        self.client.close();
    }

    pub fn handle_push_response(&mut self, push: Push, qh: &QueueHandle<Self>) {
        match push {
            Push::VoiceSettings(config) => self.voice_settings(config),
            Push::Input(update) => {
                if let Some(effect) = self.session.update(update) {
                    self.execute(effect, qh);
                }
            }
        }
    }

    /// Native editing can dispatch more input-method events. Never draw an
    /// old menu over a different field after a synchronous Wayland roundtrip.
    fn execute(&mut self, effect: Effect, qh: &QueueHandle<Self>) {
        let focus = self.session.focus();
        match effect.edit {
            Edit::Forward => unreachable!("forwarding requires the original native key"),
            Edit::None => {
                // Chromium may still report the pre-Space pinyin. Ask for a
                // fresh snapshot when its picker first opens.
                if self.session.virtual_backspace
                    && !self.pending.in_batch
                    && matches!(
                        &effect.panel,
                        Panel::Show(
                            PopupContent::Candidates {
                                composition: Some(_),
                                ..
                            },
                            _
                        )
                    )
                    && !matches!(
                        self.popup.last_content,
                        Some(PopupContent::Candidates {
                            composition: Some(_),
                            ..
                        })
                    )
                    && let Some(im) = &self.im
                {
                    im.commit(self.serial);
                }
            }
            Edit::Preedit { text, cursor } => self.commit_preedit(&text, cursor),
            Edit::Replace {
                delete_before_chars,
                text,
                learning_token,
            } => self.apply_delete_and_commit(delete_before_chars, &text, learning_token),
        }
        if focus != self.session.focus() || !self.session.field.editable() {
            return;
        }
        match effect.panel {
            Panel::Keep => {}
            Panel::Hide => self.hide_popup(),
            Panel::Show(content, Some(offer)) => self.show_candidates(Some(offer), content, qh),
            Panel::Show(content, None) => self.show_popup(&content, qh),
        }
    }

    pub fn dispatch_im(&mut self, sync: bool) -> bool {
        let Some(mut queue) = self.im_queue.take() else {
            return self.session.field.editable();
        };
        let epoch = self.session.focus();
        let result = if sync {
            queue.roundtrip(self)
        } else {
            queue.dispatch_pending(self)
        };
        self.im_queue = Some(queue);
        if let Err(err) = result {
            tracing::warn!(%err, "input method synchronization failed");
            self.should_exit = true;
            return false;
        }
        self.session.focus() == epoch && self.session.field.editable()
    }

    fn reset_session(&mut self) {
        self.post_commit = None;
        self.session.invalidate();
        self.learning_receipt = None;
        let reset = self.client.reset();
        // Resetting in place must not undo a sensitive-field suspension.
        // Only a confirmed focus-out can clear that guard.
        self.pending.learning_suspended =
            (self.session.field.active && self.pending.learning_suspended) || !reset;
    }

    fn remember_commit(&mut self, from_preedit: bool) {
        self.post_commit = self
            .session
            .context
            .before
            .clone()
            .map(|before| CommitTarget {
                before,
                from_preedit,
            });
    }

    // The daemon sees only text before the caret. A selection or an edit to
    // the right can leave that prefix unchanged. Until insertion is echoed,
    // intermediate deletions to the left are part of our own transaction.
    fn commit_target_changed(&self, text: &str, cursor: usize, anchor: usize) -> bool {
        let Some(target) = &self.post_commit else {
            return false;
        };
        let old = &self.pending;
        // Reset would make the daemon resume the stale ASCII word on the
        // next key. Keep the actual snapshot for the normal undo check.
        if self.session.virtual_backspace
            && cursor == anchor
            && !target.matches(old)
            && text
                .get(..cursor)
                .is_some_and(|s| self.session.context.is_replacement_echo(s))
        {
            return false;
        }
        let right_changed = old.has_surrounding
            && text.get(cursor..) != old.surrounding_text.get(old.surrounding_cursor..);
        let left_changed = !self.session.context.is_predicted()
            && target.matches(old)
            && text.get(..cursor) != Some(&target.before);
        cursor != anchor || right_changed || left_changed
    }

    fn refresh_commit_target(&mut self) -> bool {
        if self.post_commit.is_none() || !self.pending.has_surrounding || self.im_queue.is_none() {
            return true;
        }
        if !self.dispatch_im(true) {
            return false;
        }
        let Some(target) = &self.post_commit else {
            return false;
        };
        let deadline = Instant::now() + Duration::from_millis(30);
        if !target.from_preedit {
            // After plain keyboard input GTK reports cursor moves directly.
            return self.wait_for_commit_target(deadline, None);
        }
        // GTK can report a rectangle-only update using the previous cursor
        // while the first request is in flight. Clear and restore the empty
        // preedit in separate transactions. Require a new matching snapshot
        // for each, without inserting or deleting text.
        for restore in [false, true] {
            let Some(im) = &self.im else { return false };
            if restore {
                im.set_preedit_string(String::new(), 0, 0);
            }
            im.commit(self.serial);
            if !self.wait_for_commit_target(deadline, Some(self.surrounding_serial)) {
                return false;
            }
        }
        true
    }

    fn wait_for_commit_target(
        &mut self,
        deadline: Instant,
        previous_snapshot: Option<u32>,
    ) -> bool {
        let focus = self.session.focus();
        let waiting = |state: &Self| {
            previous_snapshot == Some(state.surrounding_serial)
                || state.pending.in_batch
                || state
                    .post_commit
                    .as_ref()
                    .is_none_or(|t| !t.matches(&state.pending))
        };
        self.wait_for_im(deadline, |state| {
            state.session.focus() == focus && waiting(state)
        });
        if self.session.focus() != focus || !self.session.field.editable() {
            return false;
        }
        if waiting(self) {
            self.reset_session();
            self.hide_popup();
            return false;
        }
        true
    }

    fn commit_preedit(&mut self, preedit: &str, cursor: usize) {
        self.post_commit = None;
        if !self.dispatch_im(true) {
            return;
        }
        if let Some(im) = &self.im {
            let c = cursor.min(preedit.len()) as i32;
            im.set_preedit_string(preedit.to_owned(), c, c);
            im.commit(self.serial);
            self.session.field.has_preedit = !preedit.is_empty();
        }
    }

    fn hide_popup(&mut self) {
        self.collection = None;
        if self.popup.is_visible() {
            self.popup.hide();
            let _ = self.conn.flush();
        }
    }

    fn show_popup(&mut self, content: &PopupContent, qh: &QueueHandle<Self>) {
        self.collection = None;
        self.draw_popup(content, qh);
    }

    fn draw_popup(&mut self, content: &PopupContent, qh: &QueueHandle<Self>) -> bool {
        if let (Some(comp), Some(shm), Some(im)) = (&self.compositor, &self.shm, &self.im) {
            let drawn = self.popup.show(
                content,
                comp,
                self.subcompositor.as_ref(),
                shm,
                im,
                self.viewporter.as_ref(),
                self.fractional_scale_mgr.as_ref(),
                qh,
            );
            let _ = self.conn.flush();
            drawn
        } else {
            false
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
        self.redraw_popup(qh);
    }

    pub fn refresh_popup_theme(&mut self, qh: &QueueHandle<Self>) {
        match self.popup.theme.poll() {
            Ok(true) => self.redraw_popup(qh),
            Ok(false) => (),
            Err(e) => tracing::warn!(error=%e,"retaining previous popup theme"),
        }
    }

    fn redraw_popup(&mut self, qh: &QueueHandle<Self>) {
        if self.popup.is_visible()
            && let Some(mut content) = self.popup.last_content.clone()
        {
            if let Some(menu) = &self.collection {
                let style = zeta_capsule::style_for(&self.popup.theme.snapshot, &content);
                content.set_heading(menu.label(style.show_shortcut_hints));
            }
            let deadline = self.popup.hide_deadline;
            self.draw_popup(&content, qh);
            self.popup.hide_deadline = deadline;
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

    fn keystroke(&self, code: u32) -> Keystroke {
        Keystroke {
            logical: LogicalKey::from_v1(self.keyval_for_evdev(code)),
            physical: zeta_linux::physical_key(code),
            modifiers: self.current_modifiers(),
        }
    }

    fn key_repeats(&self, evdev_key: u32) -> bool {
        let Some(ref st) = self.xkb_state else {
            return false;
        };
        st.get_keymap()
            .key_repeats(xkb::Keycode::new(evdev_key + 8))
    }

    // Only real pass-through presses resolve a pending Alt. Synthetic
    // Backspaces used to replace text must never reveal it to the editor.
    fn forward_app_press(&mut self, time: u32, key: u32) {
        if let Some(mods) = self.deferred_left_alt.take() {
            self.forward_key(time, EVDEV_KEY_LEFT_ALT, true);
            self.vk_mods = mods;
            self.forward_modifiers();
        }
        self.forward_key(time, key, true);
    }

    fn forward_modifiers(&self) {
        if let Some(vk) = &self.vk {
            let (down, latched, locked, group) = self.vk_mods;
            vk.modifiers(down, latched, locked, group);
        }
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

    fn atomic_delete_bytes(&self, before: Option<&str>, chars: usize) -> Option<u32> {
        // Chromium can report the prefix *before* its last insertion, even
        // when it matches our cache. It then rejects the delete but accepts
        // commit_string in the same transaction, duplicating the old word.
        if self.session.virtual_backspace {
            return None;
        }
        self.pending.delete_bytes(before, chars)
    }

    fn apply_delete_and_commit(
        &mut self,
        delete_before_chars: usize,
        text: &str,
        learning_token: Option<String>,
    ) {
        // A hint-only Commit must leave both the target and the client's
        // pending snapshot intact.
        if delete_before_chars == 0 && text.is_empty() && !self.session.field.has_preedit {
            return;
        }
        self.learning_receipt = None;
        let original_serial = self.serial;
        // Keep the locally predicted prefix separate from partial client echoes.
        // A burst of virtual keystrokes can still be in transit while decoding.
        let expected = self.session.context.before.clone();
        if self.session.field.has_preedit {
            // Popup clients publish another done after processing the last
            // preedit. Flush it before synchronizing the final commit.
            let _ = self.conn.flush();
            std::thread::sleep(Duration::from_millis(1));
        }
        if !self.dispatch_im(true) {
            return;
        }
        let Some(im) = self.im.clone() else { return };

        let (depressed, latched, locked, group) = self.vk_mods;
        let mut delete_bytes = self.atomic_delete_bytes(expected.as_deref(), delete_before_chars);
        if delete_before_chars > 0
            && !self.session.virtual_backspace
            && expected.is_some()
            && self.pending.has_surrounding
            && delete_bytes.is_none()
        {
            let deadline = Instant::now() + Duration::from_millis(3);
            while delete_bytes.is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_micros(150));
                if !self.dispatch_im(true) {
                    return;
                }
                delete_bytes = self
                    .pending
                    .delete_bytes(expected.as_deref(), delete_before_chars);
            }
        }
        let replacing = self
            .post_commit
            .take()
            .filter(|target| delete_before_chars > 0 && Some(&target.before) == expected.as_ref());
        if replacing.is_some()
            && self.pending.has_surrounding
            && self
                .pending
                .delete_bytes(expected.as_deref(), delete_before_chars)
                .is_none()
        {
            // Never turn a rejected undo into a burst of virtual Backspaces.
            self.reset_session();
            return;
        }
        let cleared_mods =
            delete_bytes.is_none() && delete_before_chars > 0 && (depressed != 0 || latched != 0);

        if delete_before_chars > 0 && delete_bytes.is_none() {
            // Chromium consumes Backspace inside an active composition.
            // End it before sending keys intended for committed text.
            if self.session.virtual_backspace && self.session.field.has_preedit {
                im.set_preedit_string(String::new(), 0, 0);
                im.commit(self.serial);
                if !self.dispatch_im(true) {
                    return;
                }
                if self.pending.has_surrounding
                    && self
                        .pending
                        .delete_bytes(expected.as_deref(), delete_before_chars)
                        .is_none()
                {
                    self.reset_session();
                    return;
                }
            }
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

            // Fall back to virtual Backspace when the client has not confirmed the range.
            // Chromium/Electron's `zwp_text_input_v3` silently rejects `delete_surrounding_text`
            // whenever its asynchronous SurroundingTextTracker lags wl_keyboard input or CJK byte offsets,
            // and terminals like Kitty do not implement surrounding_text at all.
            // Clear shortcuts before Backspace. Chromium queues keyboard edits
            // and commits in order. Use the Wayland roundtrip below instead of
            // sleeping while the editor displays a partially erased word.
            if cleared_mods {
                if let Some(ref vk) = self.vk {
                    vk.modifiers(0, 0, locked, group);
                }
                let _ = self.conn.flush();
                if !self.session.virtual_backspace {
                    std::thread::sleep(Duration::from_millis(3));
                }
            }

            let ts = self.started_at.elapsed().as_millis() as u32;
            for i in 0..delete_before_chars {
                let t = ts.wrapping_add((i as u32) * 2);
                self.forward_key(t, EVDEV_KEY_BACKSPACE, true);
                self.forward_key(t.wrapping_add(1), EVDEV_KEY_BACKSPACE, false);
            }

            let _ = self.conn.flush();
            if !self.session.virtual_backspace && (!text.is_empty() || cleared_mods) {
                let pace_ms = if cleared_mods {
                    (18 + (delete_before_chars as u64) * 2).min(40)
                } else {
                    (12 + (delete_before_chars as u64)).min(28)
                };
                std::thread::sleep(Duration::from_millis(pace_ms));
            }
            if !self.dispatch_im(true) {
                if cleared_mods && let Some(vk) = &self.vk {
                    vk.modifiers(depressed, latched, locked, group);
                }
                return;
            }
        }
        // Reset the empty preedit on each flip in a popup sequence. GTK
        // otherwise stops answering the next state-only commit.
        let clear_preedit = std::mem::take(&mut self.session.field.has_preedit)
            || replacing.is_some_and(|target| target.from_preedit);
        let submit = |serial| {
            if let Some(bytes) = delete_bytes {
                im.delete_surrounding_text(bytes, 0);
            }
            if clear_preedit {
                im.set_preedit_string(String::new(), 0, 0);
            }
            if !text.is_empty() {
                im.commit_string(text.to_string());
            }
            im.commit(serial);
        };

        // Sway rejects the entire transaction if a done was emitted between
        // our last read and commit. A sync immediately BEFORE the transaction
        // orders the serial sample with respect to done on the same queue.
        // A done *after* the transaction must never trigger another deletion.
        let sent = self.serial;
        let check_serial = self.strict_serial && delete_bytes.is_some() && self.im_queue.is_some();
        if original_serial == sent
            && let Some(token) = learning_token
        {
            self.learning_receipt = if self.session.virtual_backspace && delete_before_chars > 0 {
                learning::Receipt::chromium(
                    token,
                    &self.pending,
                    expected.as_deref(),
                    delete_before_chars,
                    text,
                )
            } else {
                learning::Receipt::prepare(
                    token,
                    &self.pending,
                    expected.as_deref(),
                    delete_before_chars,
                    delete_bytes,
                    text,
                )
            };
        }
        if let Some(queue) = &self.im_queue {
            // A pre-submit fence also lets us reject an old echo queued
            // before this transaction, without adding a blocking roundtrip.
            if check_serial || self.learning_receipt.is_some() {
                self.serial_before_commit = None;
                self.conn.display().sync(&queue.handle(), ());
            }
        }
        if check_serial {
            submit(sent);
            if !self.dispatch_im(true) {
                return;
            }
            if self.serial_before_commit.is_some_and(|prior| prior != sent)
                && self
                    .pending
                    .delete_bytes(expected.as_deref(), delete_before_chars)
                    == delete_bytes
            {
                tracing::debug!(
                    sent,
                    current = self.serial,
                    "replacing rejected Sway transaction"
                );
                submit(self.serial);
            }
        } else {
            submit(sent);
        }
        let _ = self.conn.flush();

        // A roundtrip can deliver a partial deletion. Predict from the
        // original prefix exactly once, regardless of intermediate echoes.
        self.session
            .context
            .replace(expected, delete_before_chars, text);
        if !text.is_empty() {
            self.remember_commit(clear_preedit);
        }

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
        let key = self.keystroke(evdev_key);
        if !self.session.handles(key.logical) {
            self.forward_app_press(time, evdev_key);
            return;
        }

        if self.learning_receipt.is_some() {
            let focus = self.session.focus();
            self.settle_pending_edit();
            self.learning_receipt = None;
            if focus != self.session.focus() || !self.session.field.editable() {
                self.forward_app_press(time, evdev_key);
                return;
            }
        }
        self.collection = None;
        // A state-only request consumes GTK's pending preedit. Don't spend
        // it on unrelated shortcuts such as Copy.
        let check_before_key =
            key.modifiers.has_non_shift() && key.logical == LogicalKey::Backspace;
        if check_before_key && !self.refresh_commit_target() {
            self.forward_app_press(time, evdev_key);
            return;
        }
        let effect = self.session.key(
            key,
            self.popup.theme.snapshot.doc.base.tab_picker_layout,
            |input| self.client.key(input),
        );
        if matches!(effect.edit, Edit::Forward) {
            // A passed-through English word can also be flipped at its boundary.
            if !key.modifiers.has_non_shift() {
                match key.logical {
                    LogicalKey::Character(' ' | '/' | ',' | '.' | '?' | '!' | ';' | ':') => {
                        self.remember_commit(false);
                    }
                    LogicalKey::Escape | LogicalKey::Other(_) => {}
                    _ => self.post_commit = None,
                }
            }
            if matches!(effect.panel, Panel::Hide) {
                self.hide_popup();
            }
            self.forward_app_press(time, evdev_key);
        } else {
            if !is_repeat {
                self.grabbed_keys.insert(evdev_key);
            }
            // Also protect unmodified custom bindings and picker confirmation.
            if !check_before_key
                && matches!(
                    effect.edit,
                    Edit::Replace {
                        delete_before_chars: 1..,
                        ..
                    }
                )
                && !self.refresh_commit_target()
            {
                return;
            }
            self.execute(effect, qh);
        }
    }

    fn handle_key_event(
        &mut self,
        time: u32,
        evdev_key: u32,
        state: WEnum<KeyState>,
        qh: &QueueHandle<Self>,
    ) {
        self.dispatch_im(false);
        match state {
            WEnum::Value(KeyState::Pressed) => {
                // Electron treats a lone Alt as a menu toggle. Keep it private
                // until we know whether Zeta or the application owns the chord.
                if evdev_key == EVDEV_KEY_LEFT_ALT
                    && self.session.field.editable()
                    && self.session.virtual_backspace
                    && self.keyval_for_evdev(evdev_key) == xkb::keysyms::KEY_Alt_L
                    && self.current_modifiers() == KeyModifiers::none()
                {
                    self.deferred_left_alt = Some(self.vk_mods);
                }
                if self.voice_keys.contains(&evdev_key) || self.voice_press(evdev_key, time, qh) {
                    self.voice_keys.insert(evdev_key);
                    return;
                }
                if evdev_key == EVDEV_KEY_LEFT_ALT && self.deferred_left_alt.is_some() {
                    return;
                }
                if self.collection_press(evdev_key, qh) {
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
                let hidden_alt =
                    evdev_key == EVDEV_KEY_LEFT_ALT && self.deferred_left_alt.take().is_some();
                if self.voice_keys.remove(&evdev_key) || hidden_alt {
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
                "wl_subcompositor" if state.subcompositor.is_none() => {
                    state.subcompositor =
                        Some(registry.bind::<WlSubcompositor, _, _>(name, 1, qh, ()));
                }
                "wl_output" => {
                    let proxy = registry.bind::<WlOutput, _, _>(name, version.min(3), qh, name);
                    state.outputs.insert(
                        name,
                        OutputInfo {
                            proxy,
                            size: (0, 0),
                            rotated: false,
                        },
                    );
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(registry.bind::<WlShm, _, _>(name, 1, qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_scale_mgr.is_none() => {
                    state.fractional_scale_mgr =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(name, 1, qh, ()));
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
        } else if let wl_registry::Event::GlobalRemove { name } = event
            && let Some(info) = state.outputs.remove(&name)
            && info.proxy.version() >= 3
        {
            info.proxy.release();
        }
    }
}

impl Dispatch<WlCallback, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.serial_before_commit = Some(state.serial);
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
        state.pending.in_batch = true;
        match event {
            zwp_input_method_v2::Event::Activate => {
                if state.post_commit.is_some()
                    || state.session.field.active && !state.pending.has_surrounding
                {
                    state.reset_session();
                }
                state.cancel_collection();
                state.learning_receipt = None;
                // Some clients reactivate the same widget. Keep typing
                // intact, but never credit a picker across that ambiguity.
                state.pending.learning_suspended |= state.session.field.active;
                state.pending.has_content_type = false;
                state.pending.ordinary_text = false;
                state.pending.fresh_surrounding = false;
                state.session.change_focus();
                state.voice_changed_context(true);
                state.pending.active = true;
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.cancel_collection();
                state.learning_receipt = None;
                state.voice_changed_context(true);
                state.voice_keys.clear();
                state.pending = PendingImState {
                    in_batch: true,
                    learning_suspended: state.pending.learning_suspended,
                    ..Default::default()
                };
            }
            // Hyprland can replay the outgoing field's text and purpose between
            // Deactivate and Done. Only accept metadata after Activate, even
            // when the next editor defers its own metadata until the first edit.
            zwp_input_method_v2::Event::SurroundingText {
                text,
                cursor,
                anchor,
            } if state.pending.active => {
                if state.commit_target_changed(&text, cursor as usize, anchor as usize) {
                    // Also stop a replacement already waiting on dispatch_im().
                    state.session.change_focus();
                    state.reset_session();
                    state.hide_popup();
                }
                if state.pending.fresh_surrounding {
                    state.learning_receipt = None;
                }
                state.pending.fresh_surrounding = true;
                // Forwarded typing cannot move behind an already acknowledged
                // cursor. A shorter prefix here is a real clear or cursor move,
                // even when the new field starts with the same letters.
                if state.pending.has_surrounding
                    && (cursor as usize) < state.pending.surrounding_cursor
                {
                    state.session.context.cursor_moved_back();
                }
                if state.pending.surrounding_text != text
                    || state.pending.surrounding_cursor != cursor as usize
                    || state.pending.surrounding_anchor != anchor as usize
                {
                    state.cancel_collection();
                    if !state.voice_initial_clear(&text, cursor, anchor) {
                        state.voice_changed_context(false);
                    }
                }
                state.pending.surrounding_text = text;
                state.pending.surrounding_cursor = cursor as usize;
                state.pending.surrounding_anchor = anchor as usize;
                state.pending.has_surrounding = true;
            }
            zwp_input_method_v2::Event::TextChangeCause { cause } if state.pending.active => {
                if !matches!(cause, WEnum::Value(ChangeCause::InputMethod)) {
                    state.cancel_collection();
                    state.learning_receipt = None;
                }
            }
            zwp_input_method_v2::Event::ContentType { purpose, hint } if state.pending.active => {
                let ordinary_text = matches!(
                    purpose,
                    WEnum::Value(
                        ContentPurpose::Normal | ContentPurpose::Alpha | ContentPurpose::Name
                    )
                ) && matches!(hint, WEnum::Value(_));
                // The first content type can arrive with Chromium's first text echo.
                if state.session.field.active
                    && state.pending.has_content_type
                    && state.pending.ordinary_text != ordinary_text
                {
                    state.pending.learning_suspended = true;
                }
                state.pending.has_content_type = true;
                state.pending.ordinary_text = ordinary_text;
                state.pending.is_address = matches!(
                    purpose,
                    WEnum::Value(ContentPurpose::Email | ContentPurpose::Url)
                );
                state.pending.is_password = matches!(
                    purpose,
                    WEnum::Value(ContentPurpose::Password | ContentPurpose::Pin)
                ) || u32::from(hint)
                    & (ContentHint::HiddenText | ContentHint::SensitiveData).bits()
                    != 0;
                if state.session.field.active
                    && state.session.field.is_password != state.pending.is_password
                {
                    state.pending.learning_suspended = true;
                }
                if !state.pending.ordinary_text || state.pending.is_password {
                    state.cancel_collection();
                    state.learning_receipt = None;
                }
                if state.pending.is_password || state.pending.is_address {
                    state.cancel_voice();
                }
            }
            zwp_input_method_v2::Event::Done => {
                state.pending.in_batch = false;
                let serial = state.serial;
                state.serial = serial.wrapping_add(1);
                if let Some(receipt) = state.learning_receipt.take()
                    && state.serial_before_commit == Some(serial)
                {
                    match receipt.observe(&state.pending) {
                        learning::Outcome::Confirm(token) => {
                            state.client.confirm(token);
                        }
                        learning::Outcome::Advance(receipt) => {
                            // Only Chromium needs a state-only commit to release
                            // its next snapshot. Never repeat a text edit.
                            if receipt.is_chromium()
                                && let Some(im) = &state.im
                            {
                                im.commit(state.serial);
                            }
                            state.learning_receipt = Some(receipt);
                            state.serial_before_commit = Some(state.serial);
                        }
                        learning::Outcome::Reject => {}
                    }
                }
                if state.pending.fresh_surrounding {
                    state.surrounding_serial = state.serial;
                }
                state.pending.fresh_surrounding = false;
                let change = state.session.observe(&state.pending);
                if change == FieldChange::PrivacyChanged {
                    state.hide_popup();
                    state.reset_session();
                }
                if state.session.field.is_password {
                    state.cancel_voice();
                }
                tracing::debug!(
                    serial = state.serial,
                    active = state.session.field.active,
                    has_surrounding = state.pending.has_surrounding,
                    surr_bytes = state.pending.surrounding_text.len(),
                    surr_cursor = state.pending.surrounding_cursor,
                    sb_chars = state
                        .session
                        .context
                        .before
                        .as_ref()
                        .map(|s| s.chars().count())
                        .unwrap_or(0),
                    "im_v2::Done"
                );

                if change == FieldChange::Activated {
                    state.prepare_voice_popup();
                    state.session.virtual_backspace =
                        state.client.focus(state.session.field.is_password);
                } else if change == FieldChange::Deactivated {
                    state.active_repeat = None;
                    state.grabbed_keys.clear();
                    state.hide_popup();
                    state.reset_session();
                } else if state.session.field.active && state.voice_popup_deadline.take().is_some()
                {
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
                // XKB sees the physical chord. Keep the modifier snapshot used
                // by replacement and voice commits free of any deferred Alt.
                if let Some(ref mut xkb_st) = state.xkb_state {
                    xkb_st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                let mods = (mods_depressed, mods_latched, mods_locked, group);
                if let Some(pending) = &mut state.deferred_left_alt {
                    *pending = mods;
                } else {
                    state.vk_mods = mods;
                    if state.voice.modifier().is_none() {
                        state.forward_modifiers();
                    }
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

struct OutputInfo {
    proxy: WlOutput,
    size: (i32, i32),
    rotated: bool,
}

impl Dispatch<WlOutput, u32> for WaylandImeState {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(name) else {
            return;
        };
        match event {
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => output.size = (width, height),
            wl_output::Event::Geometry {
                transform: WEnum::Value(transform),
                ..
            } => {
                use wl_output::Transform::*;
                output.rotated = matches!(transform, _90 | _270 | Flipped90 | Flipped270);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        surface: &WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.popup.owns(surface) {
            match event {
                wl_surface::Event::Enter { output } => {
                    state.popup.output = output.data::<u32>().copied()
                }
                wl_surface::Event::Leave { output }
                    if state.popup.output == output.data::<u32>().copied() =>
                {
                    state.popup.output = None
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for WaylandImeState {
    fn event(
        state: &mut Self,
        popup: &ZwpInputPopupSurfaceV2,
        event: zwp_input_popup_surface_v2::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let zwp_input_popup_surface_v2::Event::TextInputRectangle { x, .. } = event {
            let monitor = state
                .popup
                .output
                .and_then(|name| state.outputs.get(&name))
                .or_else(|| {
                    if state.outputs.len() == 1 {
                        state.outputs.values().next()
                    } else {
                        None
                    }
                });
            if let Some(info) = monitor {
                let width = if info.rotated {
                    info.size.1
                } else {
                    info.size.0
                };
                if width > 0 && state.popup.fit_flipped_row(popup, x, width) {
                    state.redraw_popup(qh);
                }
            }
        }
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
delegate_noop!(WaylandImeState: ignore WlSubcompositor);
delegate_noop!(WaylandImeState: ignore WlSubsurface);
delegate_noop!(WaylandImeState: ignore WlShm);
delegate_noop!(WaylandImeState: ignore WlShmPool);
delegate_noop!(WaylandImeState: ignore WlBuffer);
delegate_noop!(WaylandImeState: ignore wayland_client::protocol::wl_region::WlRegion);
delegate_noop!(WaylandImeState: ignore WpViewporter);
delegate_noop!(WaylandImeState: ignore WpViewport);
delegate_noop!(WaylandImeState: ignore WpFractionalScaleManagerV1);
delegate_noop!(WaylandImeState: ignore ZwpInputMethodManagerV2);
delegate_noop!(WaylandImeState: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(WaylandImeState: ignore ZwpVirtualKeyboardV1);

#[cfg(test)]
mod replacement_tests {
    use super::*;
    use zeta_frontend::is_partial_echo;

    #[test]
    fn deactivation_metadata_does_not_follow_focus_into_another_editor() {
        use zwp_input_method_v2::Event::{
            Activate, ContentType, Deactivate, Done, SurroundingText,
        };

        let (client, _server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let im = ZwpInputMethodV2::inert(conn.backend().downgrade());
        let mut ime = WaylandImeState::new(conn.clone(), "test".into(), PathBuf::new(), None);
        let send = |ime: &mut WaylandImeState, event| {
            WaylandImeState::event(ime, &im, event, &(), &conn, &queue.handle());
        };
        let text = || SurroundingText {
            text: "about:blank".into(),
            cursor: 11,
            anchor: 11,
        };
        for purpose in [
            ContentPurpose::Url,
            ContentPurpose::Password,
            ContentPurpose::Normal,
        ] {
            let content = || ContentType {
                purpose: WEnum::Value(purpose),
                hint: WEnum::Value(ContentHint::empty()),
            };
            for event in [Activate, text(), content(), Done] {
                send(&mut ime, event);
            }
            assert_eq!(ime.session.field.is_address, purpose == ContentPurpose::Url);
            assert_eq!(
                ime.session.field.is_password,
                purpose == ContentPurpose::Password
            );
            if purpose == ContentPurpose::Normal {
                assert_eq!(ime.session.context.before.as_deref(), Some("about:blank"));
            }

            // Hyprland repeats the old field's metadata after Deactivate.
            // Obsidian can send just Activate and Done until the first edit.
            for event in [Deactivate, text(), content(), Done, Activate, Done] {
                send(&mut ime, event);
            }
            assert!(ime.session.field.editable(), "inherited {purpose:?}");
            assert!(ime.session.handles(LogicalKey::Character('n')));
            assert_eq!(ime.session.context.before, None);
            assert!(!ime.pending.has_surrounding);
        }
    }

    #[test]
    fn a_confirmed_commit_expires_on_selection_caret_or_right_hand_edits() {
        use zwp_input_method_v2::Event::{Done, SurroundingText};

        let (client, _server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let seat = registry.bind::<WlSeat, _, _>(1, 7, &qh, ());
        let manager = registry.bind::<ZwpInputMethodManagerV2, _, _>(2, 1, &qh, ());
        let im = manager.get_input_method(&seat, &qh, ());
        let mut ime = WaylandImeState::new(conn.clone(), "test".into(), PathBuf::new(), None);
        ime.im = Some(im.clone());
        ime.pending.active = true;
        ime.session.field.active = true;
        let echo = |ime: &mut WaylandImeState, text: &str, cursor, anchor| {
            let update = SurroundingText {
                text: text.into(),
                cursor,
                anchor,
            };
            for event in [update, Done] {
                WaylandImeState::event(ime, &im, event, &(), &conn, &qh);
            }
        };

        for (text, cursor, anchor) in [("你好", 6, 0), ("你好", 3, 3), ("你好尾", 6, 6)] {
            echo(&mut ime, "nihao", 5, 5);
            ime.apply_delete_and_commit(5, "你好", None);
            ime.session.set_revision(7);
            // GTK can echo the deletion and insertion separately.
            echo(&mut ime, "", 0, 0);
            echo(&mut ime, "你好", 6, 6);
            echo(&mut ime, "你好", 6, 6);
            assert!(ime.session.accepts(7));
            echo(&mut ime, text, cursor, anchor);
            assert!(!ime.session.accepts(7), "{text} {cursor}/{anchor}");
        }

        // A flip after a popup commit still needs a fresh snapshot at
        // the next shortcut, even though there's no visible preedit.
        echo(&mut ime, "", 0, 0);
        ime.session.field.has_preedit = true;
        ime.apply_delete_and_commit(0, "你好", None);
        echo(&mut ime, "你好", 6, 6);
        ime.apply_delete_and_commit(2, "nihao", None);
        assert!(ime.post_commit.as_ref().unwrap().from_preedit);
        ime.apply_delete_and_commit(0, "", None);
        assert!(ime.post_commit.as_ref().unwrap().from_preedit);

        // Even if the selection arrives just before the edit is sent, a
        // rejected range must never fall back to virtual Backspaces.
        echo(&mut ime, "nihao", 5, 5);
        ime.pending.surrounding_anchor = 0;
        ime.session.virtual_backspace = true;
        ime.session.set_revision(8);
        ime.apply_delete_and_commit(5, "你好", None);
        assert!(!ime.session.accepts(8));
        assert_eq!(ime.session.context.before.as_deref(), Some("nihao"));

        // A Done without fresh surrounding text cannot confirm another edit.
        ime.remember_commit(true);
        let previous = ime.surrounding_serial;
        echo(&mut ime, "nihao", 5, 5);
        assert!(ime.wait_for_commit_target(Instant::now(), Some(previous)));
        let current = ime.surrounding_serial;
        WaylandImeState::event(&mut ime, &im, Done, &(), &conn, &qh);
        assert!(!ime.wait_for_commit_target(Instant::now(), Some(current)));
        assert!(ime.post_commit.is_none());

        // Monaco can echo just the pre-replacement line, with a different
        // accessibility suffix. Never rehydrate "dayin" into the next word.
        let original = "let count = 1;\n// dayin";
        let predicted = "let count = 1;\n// 打印";
        ime.session
            .context
            .replace(Some(original.into()), 5, "打印");
        ime.remember_commit(false);
        echo(&mut ime, "// dayin\neditor", 8, 8);
        assert_eq!(ime.session.context.before.as_deref(), Some(predicted));
        assert!(!ime.post_commit.as_ref().unwrap().matches(&ime.pending));
        echo(&mut ime, "// dayin\neditor", 8, 3);
        assert!(ime.post_commit.is_none());
    }

    #[test]
    fn late_echo_does_not_rewind_a_domain_or_dotted_name() {
        let recent = Some(Instant::now());
        // y, yi, yix, Backspace may all be awaiting echo. The first
        // occurrence of "yi" cannot confirm the deletion yet.
        assert!(is_partial_echo(Some("yi"), Some("yi"), recent, Some("yix")));
        assert!(is_partial_echo(
            Some("沉。yi"),
            Some("沉。yix"),
            recent,
            Some("沉。yix")
        ));
        assert!(is_partial_echo(
            Some("今天天气很好。nihao"),
            Some("jintiantianqihenhao"),
            recent,
            Some("jintiantianqihenhao")
        ));
        assert!(!is_partial_echo(
            Some("沉。yi"),
            Some("沉。yix"),
            recent,
            None
        ));
        assert!(is_partial_echo(Some("gmail."), Some("gmail"), recent, None));
        assert!(is_partial_echo(Some("沉。yi"), Some("沉。"), recent, None));
        assert!(!is_partial_echo(
            Some("沉。yi"),
            Some("沉。yi"),
            recent,
            None
        ));
        assert!(!is_partial_echo(Some("gmail."), Some("别的"), recent, None));
        assert!(!is_partial_echo(Some("gmail."), Some("gmail"), None, None));
    }

    #[test]
    fn chromium_must_not_delete_against_a_matching_but_stale_echo() {
        let (client, _server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let mut ime = WaylandImeState::new(conn, "test".into(), PathBuf::new(), None);
        // Electron reports the prefix preceding the most recent commit.
        // The editor already contains 你好你好 when the picker replaces the last word.
        ime.pending.has_surrounding = true;
        ime.pending.surrounding_text = "你好".into();
        ime.pending.surrounding_cursor = 6;
        ime.pending.surrounding_anchor = 6;
        assert_eq!(ime.atomic_delete_bytes(Some("你好"), 2), Some(6));
        ime.session.virtual_backspace = true;
        assert_eq!(ime.atomic_delete_bytes(Some("你好"), 2), None);
    }

    #[test]
    fn partial_backspaces_do_not_erase_the_first_committed_word() {
        for echo in ["", "ni", "nihao", "你好ni"] {
            let (local, before) = if echo.starts_with("你好") {
                ("你好你好", "你好nihao")
            } else {
                ("你好", "nihao")
            };
            assert!(
                is_partial_echo(Some(local), Some(echo), Some(Instant::now()), Some(before)),
                "{echo}"
            );
        }
        assert!(!is_partial_echo(
            Some("你好"),
            Some("n"),
            None,
            Some("nihao")
        ));
    }

    #[test]
    fn atomic_deletion_uses_confirmed_utf8_bytes_without_selection() {
        let mut state = PendingImState {
            has_surrounding: true,
            surrounding_text: "你好a🙂后".into(),
            surrounding_cursor: 11,
            surrounding_anchor: 11,
            ..Default::default()
        };
        assert_eq!(state.delete_bytes(Some("你好a🙂"), 3), Some(8));
        assert_eq!(state.delete_bytes(Some("你好a🙂"), 5), None);
        assert_eq!(state.delete_bytes(Some("你好a🙂x"), 2), None);
        state.surrounding_anchor = 0;
        assert_eq!(state.delete_bytes(Some("你好a🙂"), 3), None);
    }
}
