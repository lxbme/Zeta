mod delivery;
mod voice;
use std::collections::{HashSet, VecDeque};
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
use zeta_core::{EngineAction, KeyEvent, KeyModifiers, TabPickerLayout, keysym};
use zeta_core::ZetaEngine;
use zeta_protocol::{
    DaemonRequest, DaemonResponse, EditReply, PersonalCommand, PersonalKey, PersonalLanguage,
    PersonalResult,
};

use delivery::{Delivery, DeliveryPlan, Echo, Evidence};

use crate::client::DaemonClient;
use crate::popup::{PopupContent, PopupRenderer};

#[cfg(test)]
const EVDEV_KEY_BACKSPACE: u32 = 14;
const EVDEV_KEY_LEFT_ALT: u32 = 56;

// The protocol defaults to Normal when no content_type arrives. Some clients
// omit that event even for password fields, so require an explicit report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Field {
    #[default]
    Unclassified,
    Ordinary,
    Private,
    Address,
    Terminal,
}

impl Field {
    fn classify(purpose: WEnum<ContentPurpose>, hint: WEnum<ContentHint>) -> Self {
        if !matches!(hint, WEnum::Value(_))
            || u32::from(hint) & (ContentHint::HiddenText | ContentHint::SensitiveData).bits() != 0
        {
            return Self::Private;
        }
        match purpose {
            WEnum::Unknown(_) | WEnum::Value(ContentPurpose::Password | ContentPurpose::Pin) => {
                Self::Private
            }
            WEnum::Value(ContentPurpose::Email | ContentPurpose::Url) => Self::Address,
            // A terminal can use the same purpose for shell commands and
            // no-echo password prompts. Wayland does not report PTY echo.
            WEnum::Value(ContentPurpose::Terminal) => Self::Terminal,
            WEnum::Value(_) => Self::Ordinary,
        }
    }
}

#[derive(Debug, Default, Clone)]
struct PendingImState {
    active: bool,
    surrounding_text: String,
    surrounding_cursor: usize,
    surrounding_anchor: usize,
    has_surrounding: bool,
    fresh_surrounding: bool,
    change_cause: Option<WEnum<ChangeCause>>,
    ambiguous_change: bool,
    activated: bool,
    field: Field,
    content_type: Option<(u32, u32)>,
    restricted_since_done: bool,
    // A later ordinary report can enable preedit. Its surrounding text can
    // still contain previously private input.
    hide_context: bool,
    hidden_unsafe_cursor: bool,
}

impl PendingImState {
    fn hide_surrounding(&mut self) {
        self.hidden_unsafe_cursor = self.unsafe_cursor();
        self.hide_context = true;
        self.surrounding_text = String::new();
        self.surrounding_cursor = 0;
        self.surrounding_anchor = 0;
        self.has_surrounding = false;
        self.fresh_surrounding = false;
    }

    fn unsafe_cursor(&self) -> bool {
        if self.hide_context {
            return self.hidden_unsafe_cursor;
        }
        self.has_surrounding
            && !delivery::safe_cursor(
                &self.surrounding_text,
                self.surrounding_cursor,
                self.surrounding_anchor,
            )
    }

    fn changing_text(&self) -> bool {
        self.fresh_surrounding || self.change_cause.is_some() || self.ambiguous_change
    }

    // The protocol counts bytes. Never ask the client to erase an unconfirmed
    // range, a selection, or part of a multi-byte character.
    fn delete_bytes(&self, before: Option<&str>, chars: usize) -> Option<u32> {
        let before = before?;
        if !self.has_surrounding
            || self.surrounding_cursor != self.surrounding_anchor
            || self.surrounding_text.get(..self.surrounding_cursor) != Some(before)
        {
            return None;
        }
        delivery::delete_bytes(
            &self.surrounding_text,
            self.surrounding_cursor,
            self.surrounding_anchor,
            chars,
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SendStatus {
    Rejected,
    Sent,
    Unknown,
    Duplicate,
}

#[derive(Debug, Clone)]
struct RepeatState {
    keycode: u32,
    next_fire: Instant,
    interval: Duration,
}

struct GrabEvent {
    target: u64,
    restricted: bool,
    event: zwp_input_method_keyboard_grab_v2::Event,
}

/// Only the visible, verified candidate can be collected. The range and
/// reading editor live exclusively in the popup, never in the application.
struct Collection {
    id: zeta_core::EditId,
    word: PersonalKey,
    heading: Option<String>,
    range: Option<std::ops::Range<usize>>,
    reading: Option<String>,
    message: Option<&'static str>,
}

enum CollectionAction {
    Show,
    Confirm(PersonalKey),
    Continue,
}

impl Collection {
    fn selected(&self, range: &std::ops::Range<usize>) -> PersonalKey {
        let mut key = self.word.clone();
        if key.lang == PersonalLanguage::Chinese {
            key.text = key
                .text
                .chars()
                .skip(range.start)
                .take(range.len())
                .collect();
            key.reading = key.reading[range.clone()].to_vec();
        }
        if let Some(value) = &self.reading {
            key.reading = value.split_whitespace().map(String::from).collect();
        }
        key
    }

    fn action(&mut self, key: &KeyEvent) -> CollectionAction {
        if ZetaEngine::collect_shortcut().matches(key) {
            self.range = Some(0..self.word.reading.len());
            self.reading = None;
            self.message = None;
            return CollectionAction::Show;
        }
        let Some(range) = &mut self.range else {
            return CollectionAction::Continue;
        };
        if key.modifiers.has_non_shift() {
            return CollectionAction::Continue;
        }
        self.message = None;
        match key.keyval {
            keysym::ESCAPE => {
                self.range = None;
                self.reading = None;
            }
            keysym::RETURN | keysym::KP_ENTER => {
                let word = self.selected(self.range.as_ref().unwrap());
                return CollectionAction::Confirm(word);
            }
            _ if self.reading.is_some() => {
                let value = self.reading.as_mut().unwrap();
                if key.keyval == keysym::BACKSPACE {
                    value.pop();
                } else if let Some(c) = key.as_ascii_char() {
                    if value.len() < self.word.reading.len() * 8 {
                        if c.is_ascii_alphabetic() {
                            value.push(c.to_ascii_lowercase());
                        } else if c == ' ' || c == '\'' {
                            value.push(' ');
                        }
                    }
                } else {
                    return CollectionAction::Continue;
                }
            }
            keysym::LEFT if self.word.lang == PersonalLanguage::Chinese => {
                range.start = range.start.saturating_sub(1);
            }
            keysym::RIGHT if self.word.lang == PersonalLanguage::Chinese => {
                range.start = (range.start + 1).min(range.end - 1);
            }
            keysym::UP if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end - 1).max(range.start + 1);
            }
            keysym::DOWN if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end + 1).min(self.word.reading.len());
            }
            _ if matches!(key.as_ascii_char(), Some('r' | 'R')) => {
                self.reading = Some(String::new());
            }
            _ => return CollectionAction::Continue,
        }
        CollectionAction::Show
    }

    fn label(&self, hints: bool) -> Option<String> {
        if let Some(range) = &self.range {
            let word = self.selected(range);
            let reading = match &self.reading {
                Some(value) => format!("{value}│"),
                None => word.reading.join(" "),
            };
            let help = if self.reading.is_some() {
                "空格分音节"
            } else if self.word.lang == PersonalLanguage::Chinese && self.word.reading.len() > 1 {
                "←→ 起点 · ↑↓ 终点 · R 改读音"
            } else {
                "R 改读音"
            };
            let hint = self.message.unwrap_or(help);
            return Some(format!(
                "收录 {}  {}  ·  {hint} · ↵ 确认 · Esc 取消",
                word.text, reading
            ));
        }
        let hint = match self.message {
            Some(message) => message.to_owned(),
            None if hints => format!("{} 收录", ZetaEngine::COLLECT_SHORTCUT),
            None => return self.heading.clone(),
        };
        Some(match &self.heading {
            Some(heading) => format!("{heading}  ·  {hint}"),
            None => hint,
        })
    }
}

pub struct WaylandImeState {
    collection: Option<Collection>,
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
    im_queue: Option<wayland_client::EventQueue<Self>>,
    sync_after_focus_request: bool,
    keyboard_events: VecDeque<GrabEvent>,
    focus_epoch: u64,
    // A cursor move revokes editing evidence. Activation changes also
    // revoke authority to send a delayed physical press, even a boundary.
    // IM-v2 cannot distinguish reactivation from a widget switch.
    target_epoch: u64,
    uncertain_presses: u64,
    chromium_client: bool,
    delivery: Delivery,
    bypass_word: bool,
    // Deactivate/Activate can mean a password visibility toggle. Once a
    // masked field has been seen, no later focus event identifies that
    // widget reliably. Keep just this bit for the rest of the session.
    guard_echo: bool,
    pending: PendingImState,
    active: bool,
    serial: u32,
    preedit_text: String,
    deferred_raw: Option<String>,
    has_active_preedit: bool,
    field: Field,
    last_mode_badge: String,
    last_revision: u64,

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
            session_id,
            collection: None,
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
            im_queue: None,
            sync_after_focus_request: false,
            keyboard_events: VecDeque::new(),
            focus_epoch: 0,
            target_epoch: 0,
            uncertain_presses: 0,
            chromium_client: false,
            delivery: Delivery::default(),
            bypass_word: false,
            guard_echo: false,
            pending: PendingImState::default(),
            active: false,
            serial: 0,
            preedit_text: String::new(),
            deferred_raw: None,
            has_active_preedit: false,
            field: Field::Unclassified,
            last_mode_badge: "流".to_string(),
            last_revision: 0,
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

        // Keep input-method and grab events in wire order. Stamp keys when
        // received, but process them only outside a synchronization roundtrip.
        let queue = self.conn.new_event_queue();
        let im = im_mgr.get_input_method(seat, &queue.handle(), ());
        let grab = im.grab_keyboard(&queue.handle(), ());
        self.im_queue = Some(queue);
        let vk = vk_mgr.create_virtual_keyboard(seat, qh, ());

        self.im = Some(im);
        self.grab = Some(grab);
        self.vk = Some(vk);
        Ok(())
    }

    pub fn cleanup(&mut self) {
        self.finish_uncertain("shutdown");
        self.hide_popup();
        if self.active && !self.restricted() && self.has_active_preedit {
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
        if !self.keyboard_events.is_empty() {
            return Some(Instant::now());
        }
        let mut earliest = self
            .voice
            .expires
            .into_iter()
            .chain(self.voice.start_at)
            .chain(self.voice.popup_deadline)
            .chain(self.voice.animation_at)
            .chain(self.delivery.deadline())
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
        self.drain_keyboard(qh);
        let now = Instant::now();
        if let Some(receipt) = self.delivery.expire(now) {
            self.client.queue_receipt(receipt);
        }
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
        if !self.active || self.restricted() || self.delivery.correcting() {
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
                if !self.commit_preedit(&preedit, preedit.len()) {
                    return;
                }
                if candidates.is_empty() && preedit.is_empty() {
                    self.hide_popup();
                } else {
                    self.show_popup(
                        &PopupContent::Candidates {
                            composition: None,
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
                if !self.dispatch_im(true) || revision != self.last_revision {
                    return;
                }
                let evidence = self.edit_evidence().request();
                let before = evidence.confirmed_before.as_deref();
                let Some(bytes) = self.atomic_delete_bytes(before, delete_before_chars) else {
                    return;
                };
                if evidence.temporary_preedit
                    || bytes as usize != expected_suffix.len()
                    || !before.is_some_and(|s| s.ends_with(&expected_suffix))
                {
                    return;
                }
                self.last_revision = u64::MAX;
                self.delivery.forget_echo();
                if self.apply_delete_and_commit(bytes, &text, None) != SendStatus::Sent {
                    return;
                }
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

    pub fn dispatch_im(&mut self, sync: bool) -> bool {
        let Some(mut queue) = self.im_queue.take() else {
            // A nested call during dispatch cannot establish a fresh serial.
            // Leave any pending raw text to the outermost synchronization.
            return self.active && !self.restricted();
        };
        let epoch = self.focus_epoch;
        let mut result = if sync {
            queue.roundtrip(self)
        } else {
            queue.dispatch_pending(self)
        };
        // A sync callback can arrive in the same read as a Done that blocks
        // on the daemon. Each such pass needs a *new* sync before any text
        // or queued press can use the current target and serial.
        while result.is_ok()
            && !self.should_exit
            && std::mem::take(&mut self.sync_after_focus_request)
        {
            result = queue.roundtrip(self);
        }
        let handle = queue.handle();
        self.im_queue = Some(queue);
        if let Err(err) = result {
            tracing::warn!(%err, "input method synchronization failed");
            self.should_exit = true;
            return false;
        }
        if self.should_exit {
            return false;
        }
        if sync {
            self.flush_deferred_raw();
        } else {
            self.drain_keyboard(&handle);
        }
        self.focus_epoch == epoch && self.active && !self.restricted()
    }

    fn commit_preedit(&mut self, preedit: &str, cursor: usize) -> bool {
        if !self.dispatch_im(true) || self.delivery.correcting() {
            return false;
        }
        self.queue_preedit(preedit, cursor);
        true
    }

    fn queue_preedit(&mut self, preedit: &str, cursor: usize) {
        if let Some(im) = &self.im {
            let c = cursor.min(preedit.len()) as i32;
            im.set_preedit_string(preedit.to_owned(), c, c);
            im.commit(self.serial);
            self.has_active_preedit = !preedit.is_empty();
            self.preedit_text = preedit.to_owned();
        }
    }

    fn show_candidates(
        &mut self,
        id: zeta_core::EditId,
        offer: Option<PersonalKey>,
        mut content: PopupContent,
        qh: &QueueHandle<Self>,
    ) {
        let collection = offer.and_then(|word| {
            let PopupContent::Candidates {
                composition,
                selected_index,
                candidates,
                ..
            } = &content
            else {
                return None;
            };
            if candidates.get(*selected_index)?.text != word.text
                || word.reading.is_empty()
                || (word.lang == PersonalLanguage::Chinese
                    && word.text.chars().count() != word.reading.len())
            {
                return None;
            }
            Some(Collection {
                id,
                word,
                heading: composition.clone(),
                range: None,
                reading: None,
                message: None,
            })
        });
        if let Some(menu) = &collection {
            content.set_heading(menu.label(self.popup.theme.show_shortcut_hints));
        }
        self.show_popup(&content, qh);
        if self.popup.is_visible() {
            self.collection = collection;
        }
    }

    fn collection_press(&mut self, code: u32, time: u32, qh: &QueueHandle<Self>) -> bool {
        if self.collection.is_none()
            || !self.active
            || self.restricted()
            || self.bypass_word
            || self.delivery.correcting()
            || self.pending.unsafe_cursor()
            || self.pending.changing_text()
        {
            return false;
        }
        let sym = self.keyval_for_evdev(code);
        if keysym::is_modifier(sym) {
            return false;
        }
        let key = KeyEvent::special(sym, self.current_modifiers());
        let mut menu = self.collection.take().unwrap();
        let action = menu.action(&key);
        if matches!(action, CollectionAction::Continue) {
            return false;
        }
        // Recheck the focus and any pending field classification before
        // exposing a reading or passing a confirmed action to the daemon.
        if !self.check_target(self.target_epoch, time, code, None) {
            return true;
        }
        if menu.id.focus_epoch != self.focus_epoch
            || self.pending.unsafe_cursor()
            || self.pending.changing_text()
            || self.delivery.correcting()
            || self.bypass_word
        {
            return false;
        }
        self.grabbed_keys.insert(code);
        self.active_repeat = None;
        if let CollectionAction::Confirm(key) = action {
            let response = self.client.request(&DaemonRequest::Personal {
                command: PersonalCommand::Collect {
                    key,
                    picker: Some(menu.id.clone()),
                },
            });
            // An uncertain save must not repeat the operation, inject Return,
            // or repaint a menu in another field.
            if !self.dispatch_im(true)
                || menu.id.focus_epoch != self.focus_epoch
                || self.pending.changing_text()
                || self.pending.unsafe_cursor()
            {
                return true;
            }
            let result = match response {
                Some(DaemonResponse::Personal(reply)) => Some(reply.result),
                _ => None,
            };
            menu.message = Some(match result {
                Some(PersonalResult::Saved) => "已收录并保存",
                Some(PersonalResult::Pending) => "已收录，等待保存",
                Some(PersonalResult::AlreadyRetained) => "已收录过此词",
                Some(PersonalResult::Unsaved) => "已生效，保存失败，请在词库中重试",
                Some(PersonalResult::Invalid) => "读音无效，请用退格修改",
                Some(PersonalResult::Stale) => "候选已失效，请重新选择",
                Some(_) => "无法收录，请检查词库状态",
                None => "收录结果未知，请检查个人词库",
            });
            if result != Some(PersonalResult::Invalid) {
                menu.range = None;
                menu.reading = None;
            }
        }
        if let Some(mut content @ PopupContent::Candidates { .. }) = self.popup.last_content.clone()
        {
            content.set_heading(menu.label(self.popup.theme.show_shortcut_hints));
            self.show_popup(&content, qh);
            self.collection = Some(menu);
        }
        true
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
        self.render_popup(content, qh);
    }

    fn render_popup(&mut self, content: &PopupContent, qh: &QueueHandle<Self>) {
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
                self.render_popup(&content, qh);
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

    // Only real pass-through presses resolve a pending Alt.
    fn forward_app_press(&mut self, time: u32, key: u32) {
        if let Some(mods) = self.deferred_left_alt.take() {
            // A deferred voice modifier now belongs to the application.
            self.voice_keys.remove(&EVDEV_KEY_LEFT_ALT);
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
        if self.chromium_client {
            return None;
        }
        self.pending.delete_bytes(before, chars)
    }

    fn finish_uncertain(&mut self, reason: &'static str) {
        if let Some(receipt) = self.delivery.unknown(reason) {
            self.client.queue_receipt(receipt);
        }
    }

    fn change_target(&mut self) {
        // A password reveal can deactivate and reactivate the very same
        // widget. Keep only the literal-word bit. Even a fresh empty echo
        // may be followed by the earlier private text.
        self.bypass_word |= self.has_active_preedit || self.deferred_raw.is_some();
        self.deferred_raw = None;
        self.guard_echo |= self.pending.hide_context;
        self.reset_context();
        self.target_epoch = self.focus_epoch;
    }

    fn reset_context(&mut self) {
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        if let Some(receipt) = self.delivery.change_focus(self.focus_epoch) {
            self.client.queue_receipt(receipt);
        }
        self.last_revision = u64::MAX;
        self.active_repeat = None;
        self.preedit_text.clear();
        self.has_active_preedit = false;
        self.hide_popup();
    }

    fn restricted(&self) -> bool {
        self.field != Field::Ordinary
            || self.pending.field != Field::Ordinary
            || self.pending.restricted_since_done
            || self.pending.activated
    }

    fn edit_evidence(&self) -> Evidence {
        self.delivery
            .evidence(self.chromium_client || self.pending.hide_context)
    }

    fn guard_reactivated_context(&mut self, activated: bool, external: &mut bool) {
        if !self.guard_echo || !self.active || self.restricted() {
            return;
        }
        let pending = &mut self.pending;
        if !pending.fresh_surrounding {
            if activated {
                pending.hide_surrounding();
            }
            return;
        }
        // An empty baseline permits streaming. Each nonempty echo must
        // independently match public state derived from that baseline.
        // A valid echo cannot vouch for a later one, even in this field.
        if pending.surrounding_text.is_empty() {
            return;
        }
        if *external
            || !self.delivery.knows_context(
                &pending.surrounding_text,
                pending.surrounding_cursor,
                pending.surrounding_anchor,
            )
        {
            pending.hide_surrounding();
            *external = true;
        }
    }

    /// There is no target-bound delayed send. Matching text, window class
    /// or activation order cannot prove a key still belongs to this field.
    fn check_target(
        &mut self,
        target: u64,
        time: u32,
        keycode: u32,
        edit: Option<&EditReply>,
    ) -> bool {
        self.dispatch_im(true);
        let same_widget = self.target_epoch == target && self.active && !self.should_exit;
        if same_widget && !self.restricted() {
            return true;
        }
        if let Some(edit) = edit
            && matches!(edit.action, EngineAction::Commit { .. })
        {
            self.client
                .queue_receipt(self.delivery.reject(edit.id.clone()));
        }
        if same_widget {
            // The widget just switched to a restricted mode. Its
            // physical press still belongs here, but cannot go through IME.
            self.forward_restricted(time, keycode);
        } else if self.target_epoch != target {
            self.withhold_press(keycode);
        } else {
            // Transport failures are not confirmed focus-loss cancellations.
            self.grabbed_keys.insert(keycode);
            self.active_repeat = None;
            tracing::error!("input method unavailable during key delivery");
        }
        false
    }

    fn withhold_press(&mut self, keycode: u32) {
        self.grabbed_keys.insert(keycode);
        self.active_repeat = None;
        // A withheld Space did not reach the app. Only a subsequent
        // delivered boundary can end this word. Keep no private key data.
        self.bypass_word = true;
        self.uncertain_presses = self.uncertain_presses.saturating_add(1);
        tracing::warn!(
            uncertain_presses = self.uncertain_presses,
            "withheld in-flight key after ambiguous target change"
        );
    }

    /// Queue exactly one input-method-v2 transaction at the validated serial.
    /// No event dispatch, flush or virtual key can interleave delete and commit.
    fn apply_delete_and_commit(
        &mut self,
        bytes: u32,
        text: &str,
        next_preedit: Option<&str>,
    ) -> SendStatus {
        let Some(im) = &self.im else {
            return SendStatus::Rejected;
        };
        if !self.active || self.restricted() || self.delivery.correcting() {
            return SendStatus::Rejected;
        }
        if bytes > 0 {
            im.delete_surrounding_text(bytes, 0);
        }
        if self.has_active_preedit || next_preedit.is_some() {
            let preedit = next_preedit.unwrap_or_default();
            let cursor = preedit.len() as i32;
            im.set_preedit_string(preedit.to_owned(), cursor, cursor);
            self.preedit_text = preedit.to_owned();
            self.has_active_preedit = !preedit.is_empty();
        }
        if !text.is_empty() {
            im.commit_string(text.to_owned());
        }
        im.commit(self.serial);
        if self.conn.flush().is_err() {
            return SendStatus::Unknown;
        }
        SendStatus::Sent
    }

    fn deliver(&mut self, edit: &EditReply, evidence: &Evidence) -> SendStatus {
        let EngineAction::Commit { text, .. } = &edit.action else {
            return SendStatus::Rejected;
        };
        let bytes = match self.delivery.plan(edit, evidence) {
            DeliveryPlan::Reject => return SendStatus::Rejected,
            DeliveryPlan::Duplicate => return SendStatus::Duplicate,
            DeliveryPlan::Send(bytes) => bytes,
        };
        let status = self.apply_delete_and_commit(bytes, text, edit.next_preedit.as_deref());
        if status != SendStatus::Rejected {
            self.delivery.sent(edit, bytes, Instant::now());
            if status == SendStatus::Unknown {
                self.finish_uncertain("flush failed");
            }
        }
        status
    }

    /// Only the raw letters already consumed by this widget are restored.
    /// Do not submit a conversion, delete text or request learning feedback.
    fn flush_raw_preedit(&mut self) {
        if self.has_active_preedit {
            let raw = std::mem::take(&mut self.preedit_text);
            self.apply_delete_and_commit(0, &raw, None);
        }
    }

    /// Only public letters already consumed by this exact widget can be
    /// queued here. Finish them locally at the last Done serial, even when
    /// the widget has since become private. Never convert, delete or retry.
    fn flush_deferred_raw(&mut self) {
        if let Some(raw) = self.deferred_raw.take()
            && let Some(im) = &self.im
            && self.active
            && self.pending.active
            && !self.should_exit
        {
            im.set_preedit_string(String::new(), 0, 0);
            im.commit_string(raw);
            im.commit(self.serial);
            self.delivery.forget_echo();
            if self.conn.flush().is_err() {
                tracing::warn!("unable to confirm raw preedit flush");
            }
        }
    }

    fn continues_word(&self, key: &KeyEvent) -> bool {
        if self.bypass_word {
            // A shortcut, cursor move or modifier supplies no separator.
            return !Delivery::word_boundary(key);
        }
        !key.modifiers.has_non_shift()
            && (key.keyval == keysym::BACKSPACE
                || key
                    .as_ascii_char()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '_' | '-')))
    }

    fn forward_restricted(&mut self, time: u32, evdev_key: u32) {
        // Retain only whether a literal word is in progress. A subsequent
        // ordinary report must not make a suffix independently convertible.
        let sym = self.keyval_for_evdev(evdev_key);
        if !keysym::is_modifier(sym) {
            self.bypass_word =
                self.continues_word(&KeyEvent::special(sym, self.current_modifiers()));
        }
        self.forward_app_press(time, evdev_key);
    }

    /// Forward the actual press once and keep a bypassed word together.
    fn bypass_key(&mut self, key: &KeyEvent, time: u32, evdev_key: u32) {
        self.last_revision = u64::MAX;
        self.hide_popup();
        self.flush_raw_preedit();
        if !self.bypass_word {
            // The lost reply may have changed the remote composition. A
            // later successful request must not resume that stale buffer.
            self.focus_epoch = self.delivery.invalidate_composition();
        }
        self.bypass_word = self.continues_word(key);
        self.delivery.bypassed(key);
        self.forward_app_press(time, evdev_key);
    }

    fn process_key_press(
        &mut self,
        evdev_key: u32,
        time: u32,
        is_repeat: bool,
        qh: &QueueHandle<Self>,
    ) {
        // When no text input field is focused, or compositor hasn't activated us, pass straight through
        if !self.active || self.restricted() {
            self.forward_app_press(time, evdev_key);
            return;
        }

        let keyval = self.keyval_for_evdev(evdev_key);
        // Modifiers must never dismiss popups or hints.
        if keyval == 0 || keysym::is_modifier(keyval) {
            self.forward_app_press(time, evdev_key);
            return;
        }

        let key = KeyEvent::special(keyval, self.current_modifiers());
        let target = self.target_epoch;
        if self.bypass_word || self.pending.unsafe_cursor() {
            self.bypass_key(&key, time, evdev_key);
            return;
        }

        // Give already forwarded keys a bounded opportunity to reach the app
        // at a boundary. Never use predicted text if they do not.
        let boundary = key
            .as_ascii_char()
            .is_some_and(|ch| !ch.is_ascii_alphanumeric());
        if self.delivery.deadline().is_some() || (boundary && self.delivery.has_predictions()) {
            let deadline = Instant::now() + Duration::from_millis(3);
            loop {
                if !self.check_target(target, time, evdev_key, None) {
                    return;
                }
                if !(self.delivery.deadline().is_some()
                    || (boundary && self.delivery.has_predictions()))
                    || Instant::now() >= deadline
                {
                    break;
                }
                std::thread::sleep(Duration::from_micros(150));
            }
            self.finish_uncertain("new key before confirmation");
            if self.bypass_word || self.pending.unsafe_cursor() {
                self.bypass_key(&key, time, evdev_key);
                return;
            }
        }

        // An Other deletion is only provisional. A boundary, repeat or
        // conflicting operation ends it locally, through the original key.
        let correcting = self.delivery.correcting();
        if correcting
            && (is_repeat || self.pending.changing_text() || !self.delivery.can_retype(&key))
        {
            self.bypass_key(&key, time, evdev_key);
            return;
        }
        let evidence = self.edit_evidence();
        let reply = self.client.verified_key(
            &self.session_id,
            self.focus_epoch,
            key.clone(),
            evidence.request(),
        );
        // Includes pass-through, preedit and transport failure. All of these
        // used to be able to forward an old field's key after a slow reply.
        if !self.check_target(target, time, evdev_key, reply.as_ref()) {
            return;
        }
        let Some(edit) = reply else {
            self.bypass_key(&key, time, evdev_key);
            return;
        };
        if edit.id.focus_epoch != self.focus_epoch
            || self.pending.unsafe_cursor()
            || (self.pending.changing_text()
                && !matches!(edit.action, EngineAction::PassThrough { .. }))
            || (correcting
                && (!self.delivery.can_retype(&key)
                    || self.pending.changing_text()
                    || edit.chromium_client
                    || !matches!(edit.action, EngineAction::PassThrough { .. })))
        {
            if matches!(edit.action, EngineAction::Commit { .. }) {
                self.client.queue_receipt(self.delivery.reject(edit.id));
            }
            self.bypass_key(&key, time, evdev_key);
            return;
        }
        self.delivery.accepted_key();
        self.chromium_client = edit.chromium_client;
        self.last_revision = u64::MAX;
        if edit.preserved_boundary {
            self.delivery.degrade("unconfirmed raw boundary");
        }
        if matches!(edit.action, EngineAction::Commit { .. }) {
            match self.deliver(&edit, &evidence) {
                SendStatus::Rejected => {
                    self.client.queue_receipt(self.delivery.reject(edit.id));
                    self.bypass_key(&key, time, evdev_key);
                    return;
                }
                SendStatus::Duplicate | SendStatus::Unknown => {
                    if !is_repeat {
                        self.grabbed_keys.insert(evdev_key);
                    }
                    return;
                }
                SendStatus::Sent => {}
            }
        }

        match edit.action {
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
                // GTK can repeat an empty activation with cause Other.
                // Predict what this public key would produce there without
                // reinstating the revoked echo as evidence.
                let empty_hint = self.guard_echo
                    && self.pending.has_surrounding
                    && self.pending.surrounding_text.is_empty()
                    && !self.pending.unsafe_cursor();
                let stream_key = !is_repeat
                    && self.vk.is_some()
                    && !self.has_active_preedit
                    && !self.chromium_client
                    && !self.pending.hide_context
                    && !self.pending.changing_text()
                    && (key.keyval != keysym::BACKSPACE || self.delivery.confirmed(&evidence));
                self.delivery.forward(&key, empty_hint, stream_key);
                self.forward_app_press(time, evdev_key);
            }
            EngineAction::UpdatePreedit {
                revision,
                preedit,
                composition,
                cursor,
                candidates,
                selected_index,
                mode_badge,
                hint,
                ..
            } => {
                self.delivery.break_letter_run();
                if !is_repeat {
                    self.grabbed_keys.insert(evdev_key);
                }
                self.last_revision = revision;
                self.last_mode_badge = short_badge(&mode_badge);

                if !preedit.is_empty() || self.has_active_preedit {
                    // check_target just synchronized the queue. Do not
                    // dispatch more events before publishing the preview.
                    self.queue_preedit(&preedit, cursor);
                }
                if preedit.is_empty() && candidates.is_empty() {
                    self.hide_popup();
                } else {
                    let (page_label, show_page_keys) = extract_page_info(hint.as_deref());
                    let grid = preedit.is_empty()
                        && self.popup.theme.tab_picker_layout == TabPickerLayout::Grid;
                    self.show_candidates(
                        edit.id,
                        edit.collect,
                        PopupContent::Candidates {
                            composition,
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

                if !candidates.is_empty() {
                    let (page_label, show_page_keys) = extract_page_info(hint.as_deref());
                    self.show_candidates(
                        edit.id,
                        edit.collect,
                        PopupContent::Candidates {
                            composition: None,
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
                if self.restricted() {
                    self.forward_restricted(time, evdev_key);
                    return;
                }
                // Electron treats a lone Alt as a menu toggle. Keep it private
                // until we know whether Zeta or the application owns the chord.
                if evdev_key == EVDEV_KEY_LEFT_ALT
                    && self.active
                    && self.chromium_client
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
                if self.collection_press(evdev_key, time, qh) {
                    return;
                }
                let target = self.target_epoch;
                self.process_key_press(evdev_key, time, false, qh);
                if self.target_epoch != target || self.should_exit || self.restricted() {
                    return;
                }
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

// A delayed surrounding-text echo can arrive between two forwarded keys.
// Keep our newer prefix briefly, but accept actual changes and cursor moves.
// The original client report remains available for deletion validation.
fn is_partial_echo(
    local: Option<&str>,
    echo: Option<&str>,
    predicted: Option<Instant>,
    before_edit: Option<&str>,
) -> bool {
    matches!((local, echo, predicted), (Some(local), Some(echo), Some(at))
        if at.elapsed() < Duration::from_millis(25)
            && (before_edit.is_some_and(|s| s.starts_with(echo))
                || (local != echo && local.starts_with(echo))))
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
                state.change_target();
                state.voice_changed_context(true);
                state.pending = PendingImState {
                    active: true,
                    activated: true,
                    ..Default::default()
                };
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.change_target();
                // Cancel the recording, but keep ownership of each consumed
                // press in voice_keys until its physical release.
                state.voice_changed_context(true);
                state.pending = PendingImState::default();
            }
            zwp_input_method_v2::Event::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                if !state.pending.active {
                    return;
                }
                if state.pending.hide_context {
                    // Even after a type change, never expose this widget's
                    // earlier text as evidence. Still honor unsafe selections.
                    state.pending.hidden_unsafe_cursor =
                        !delivery::safe_cursor(&text, cursor as usize, anchor as usize);
                    state.voice_changed_context(false);
                    return;
                }
                if state.pending.surrounding_text != text
                    || state.pending.surrounding_cursor != cursor as usize
                    || state.pending.surrounding_anchor != anchor as usize
                {
                    state.voice_changed_context(false);
                }
                state.pending.ambiguous_change |= state.pending.fresh_surrounding;
                state.pending.surrounding_text = text;
                state.pending.surrounding_cursor = cursor as usize;
                state.pending.surrounding_anchor = anchor as usize;
                state.pending.has_surrounding = true;
                state.pending.fresh_surrounding = true;
            }
            zwp_input_method_v2::Event::TextChangeCause { cause } => {
                state.pending.ambiguous_change |=
                    state.pending.change_cause.replace(cause).is_some();
            }
            zwp_input_method_v2::Event::ContentType { purpose, hint } => {
                let content_type = (u32::from(purpose), u32::from(hint));
                if state
                    .pending
                    .content_type
                    .replace(content_type)
                    .is_some_and(|prev| prev != content_type)
                {
                    if state.delivery.correcting() {
                        state.pending.ambiguous_change = true;
                    } else {
                        state.delivery.break_letter_run();
                    }
                }
                state.pending.field = Field::classify(purpose, hint);
                if state.pending.field != Field::Ordinary {
                    state.active_repeat = None;
                    state.pending.restricted_since_done = true;
                    state.pending.hide_surrounding();
                    state.cancel_voice();
                }
            }
            zwp_input_method_v2::Event::Done => {
                state.serial = state.serial.wrapping_add(1);
                let was_active = state.active;
                let activated = std::mem::take(&mut state.pending.activated);
                // A restriction followed by Normal in the same batch still
                // revokes the old public echo, even if the final type matches.
                let restricted = std::mem::take(&mut state.pending.restricted_since_done);
                let changed_type = state.field != state.pending.field
                    || (restricted && state.field == Field::Ordinary);
                if changed_type && was_active && !activated && state.pending.active {
                    // Do not commit from inside Done. A later Done can
                    // supersede its serial or designate a different widget.
                    if state.has_active_preedit && state.field == Field::Ordinary {
                        state.deferred_raw = Some(std::mem::take(&mut state.preedit_text));
                    }
                    // A classification reset must not split a literal word
                    // whose first key was already drained before this Done.
                    state.reset_context();
                }
                state.active = state.pending.active;
                state.field = state.pending.field;
                let cause = state.pending.change_cause.take();
                let ambiguous = std::mem::take(&mut state.pending.ambiguous_change);
                // GTK marks physical Backspace as Other. Keep the composition
                // only for the exact local prediction, never as an observation.
                let deferred = !ambiguous
                    && cause == Some(WEnum::Value(ChangeCause::Other))
                    && state.pending.fresh_surrounding
                    && state.delivery.defer_backspace(
                        &state.pending.surrounding_text,
                        state.pending.surrounding_cursor,
                        state.pending.surrounding_anchor,
                    );
                let mut external = ambiguous
                    || match cause {
                        Some(WEnum::Value(ChangeCause::InputMethod)) => false,
                        Some(_) => !deferred,
                        None => state.delivery.correcting() && state.pending.fresh_surrounding,
                    };
                state.guard_reactivated_context(activated, &mut external);
                if state.active && state.field == Field::Unclassified {
                    state.pending.hide_surrounding();
                    state.cancel_voice();
                    if activated && let Some(im) = &state.im {
                        // Electron may wait for a text-input done before
                        // sending content_type. Acknowledge activation once,
                        // without a string, preedit, deletion or any input.
                        im.commit(state.serial);
                    }
                }
                // Done alone can be a preedit/caret update. Only a genuinely
                // new surrounding_text event may resolve an outstanding edit.
                let fresh = std::mem::take(&mut state.pending.fresh_surrounding);
                let external = external && was_active && !activated && !changed_type;
                if (fresh || external) && state.active && !state.restricted() {
                    let moved = if external {
                        // GTK can report Other with the *old* cursor while
                        // the user selects text. Even an exact match is stale.
                        state.voice_changed_context(false);
                        state.finish_uncertain("external text change");
                        state.delivery.forget_echo();
                        Some(state.delivery.invalidate_composition())
                    } else if deferred {
                        state.voice_changed_context(false);
                        state.last_revision = u64::MAX;
                        state.hide_popup();
                        None
                    } else {
                        // Some v3 clients never send text_change_cause.
                        // Their ordinary echoes still use normal prediction
                        // rules, but cannot establish a Backspace source.
                        if cause.is_none() {
                            state.delivery.break_letter_run();
                        }
                        let echo = Echo {
                            focus_epoch: state.focus_epoch,
                            text: state.pending.surrounding_text.clone(),
                            cursor: state.pending.surrounding_cursor,
                            anchor: state.pending.surrounding_anchor,
                        };
                        if let Some(receipt) = state.delivery.observe(&echo) {
                            state.client.queue_receipt(receipt);
                        }
                        state.delivery.take_external_edit()
                    };
                    if let Some(epoch) = moved {
                        // A changed cursor/selection invalidates edit authority
                        // without lifting a fallback in the same field.
                        state.focus_epoch = epoch;
                        state.last_revision = u64::MAX;
                        state.bypass_word |= state.has_active_preedit;
                        state.hide_popup();
                    }
                }

                if state.active && (activated || !was_active || changed_type) {
                    state.prepare_voice_popup();
                    state.sync_after_focus_request = true;
                    let focus = state.client.request(&DaemonRequest::FocusIn {
                        session_id: state.session_id.clone(),
                        app_class: String::new(),
                        app_title: String::new(),
                        is_password: state.field == Field::Private,
                    });
                    state.chromium_client = matches!(
                        focus,
                        Some(DaemonResponse::Ok {
                            chromium_client: true
                        })
                    );
                } else if !state.active && was_active {
                    state.has_active_preedit = false;
                    state.active_repeat = None;
                    state.hide_popup();
                    state.sync_after_focus_request = true;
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
        _: &QueueHandle<Self>,
    ) {
        let restricted = state.restricted();
        if restricted
            && state.pending.active
            && matches!(
                event,
                zwp_input_method_keyboard_grab_v2::Event::Key {
                    state: WEnum::Value(KeyState::Pressed),
                    ..
                }
            )
        {
            // A press can precede the very first Done. Its eventual echo
            // remains private even when that Done classifies the field.
            state.pending.hide_surrounding();
        }
        state.keyboard_events.push_back(GrabEvent {
            target: state.target_epoch,
            restricted,
            event,
        });
    }
}

impl WaylandImeState {
    fn drain_keyboard(&mut self, qh: &QueueHandle<Self>) {
        self.flush_deferred_raw();
        while let Some(GrabEvent {
            target,
            restricted,
            event,
        }) = self.keyboard_events.pop_front()
        {
            if let zwp_input_method_keyboard_grab_v2::Event::Key {
                time,
                key,
                state: WEnum::Value(KeyState::Pressed),
                ..
            } = event
            {
                if target != self.target_epoch {
                    self.withhold_press(key);
                    continue;
                }
                if restricted || self.restricted() {
                    self.forward_restricted(time, key);
                    continue;
                }
            }
            self.handle_grab_event(event, qh);
        }
    }

    fn handle_grab_event(
        &mut self,
        event: zwp_input_method_keyboard_grab_v2::Event,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Keymap { format, fd, size } => {
                let raw_fmt: u32 = format.into();
                if let Some(ref vk) = self.vk {
                    vk.keymap(raw_fmt, fd.as_fd(), size);
                }
                if let Some(keymap_str) = read_keymap_fd(&fd, size as usize) {
                    if let Some(km) = xkb::Keymap::new_from_string(
                        &self.xkb_ctx,
                        keymap_str,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    ) {
                        self.xkb_state = Some(xkb::State::new(&km));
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
                self.handle_key_event(time, key, key_state, qh);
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
                if let Some(ref mut xkb_st) = self.xkb_state {
                    xkb_st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                let mods = (mods_depressed, mods_latched, mods_locked, group);
                if let Some(pending) = &mut self.deferred_left_alt {
                    *pending = mods;
                } else {
                    self.vk_mods = mods;
                    if self.voice.modifier.is_none() {
                        self.forward_modifiers();
                    }
                }
            }
            zwp_input_method_keyboard_grab_v2::Event::RepeatInfo { rate, delay } => {
                self.repeat_rate = rate;
                self.repeat_delay_ms = delay;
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

#[cfg(test)]
mod replacement_tests {
    use super::*;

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
        ime.chromium_client = true;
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
        assert!(!is_partial_echo(Some("你好"), Some("n"), None, Some("nihao")));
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
