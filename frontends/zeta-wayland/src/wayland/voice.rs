use super::*;
use crate::popup::voice::{BARS, VoiceCapsule};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use zeta_core::voice::{Mode, VoiceConfig};
use zeta_protocol::{VoiceCommand, VoiceEvent};

// Clients with an unchanged cursor rectangle may not commit another text-input state.
const POPUP_SYNC_TIMEOUT: Duration = Duration::from_millis(50);
const MODIFIER_HOLD: Duration = Duration::from_millis(220);
const ESC: u32 = 1;
const ENTER: u32 = 28;

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Recording,
    Waiting,
    Retry(String),
    Confirm(String),
    Error(String),
}

#[derive(Default)]
pub(super) struct Voice {
    pub(super) config: VoiceConfig,
    phase: Phase,
    stream: Option<UnixStream>,
    buffer: Vec<u8>,
    moved: bool,
    levels: [u8; BARS],
    preview: String,
    pub(super) popup_deadline: Option<Instant>,
    pub(super) animation_at: Option<Instant>,
    frame: u8,
    millis: u32,
    pub(super) expires: Option<Instant>,
    pub(super) modifier: Option<u32>,
    pub(super) start_at: Option<Instant>,
}

impl Voice {
    fn reset(&mut self, phase: Phase) {
        self.expires = match phase {
            Phase::Error(_) => Some(Instant::now() + Duration::from_secs(5)),
            Phase::Confirm(_) => Some(Instant::now() + Duration::from_secs(120)),
            _ => None,
        };
        self.phase = phase;
        self.stream = None;
        self.buffer.clear();
        self.moved = false;
        self.levels = [0; BARS];
        self.preview.clear();
        self.frame = 0;
        self.popup_deadline = None;
        self.animation_at = None;
        self.millis = 0;
    }

    pub(super) fn disarm(&mut self) {
        self.modifier = None;
        self.start_at = None;
    }

    fn start(&mut self, path: &std::path::Path) -> io::Result<()> {
        self.reset(Phase::Recording);
        let mut stream = UnixStream::connect(path)?;
        stream.set_nonblocking(true)?;
        let mut request = serde_json::to_vec(&DaemonRequest::VoiceStart {
            config: self.config.clone(),
        })?;
        request.push(b'\n');
        stream.write_all(&request)?;
        self.stream = Some(stream);
        Ok(())
    }

    fn send(&mut self, command: VoiceCommand) {
        let mut data = serde_json::to_vec(&command).expect("unit enum");
        data.push(b'\n');
        if self
            .stream
            .as_mut()
            .is_some_and(|s| s.write_all(&data).is_ok())
        {
            self.phase = Phase::Waiting;
        } else {
            self.reset(Phase::Error("语音连接已断开".into()));
        }
    }

    // A nonblocking read can split JSON or a multibyte character anywhere.
    fn read_event(&mut self) -> io::Result<Option<VoiceEvent>> {
        let Some(stream) = &mut self.stream else {
            return Ok(None);
        };
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let event = serde_json::from_slice(&self.buffer[..end])?;
                self.buffer.drain(..=end);
                return Ok(Some(event));
            }
            let mut chunk = [0; 4096];
            match stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    fn can_commit(&self, same_window: bool, active: bool, sensitive: bool, preedit: bool) -> bool {
        self.config.auto_commit && !self.moved && same_window && active && !sensitive && !preedit
    }

    fn content(&self) -> Option<PopupContent> {
        let local = self.config.is_local();
        Some(PopupContent::Voice(match &self.phase {
            Phase::Idle => return None,
            Phase::Recording => VoiceCapsule::Recording {
                levels: self.levels,
                preview: self.preview.clone(),
                seconds: self.millis / 1000,
                remaining: self
                    .config
                    .max_duration_secs
                    .saturating_sub(self.millis / 1000),
                local,
            },
            Phase::Waiting => VoiceCapsule::Waiting {
                frame: self.frame,
                preview: self.preview.clone(),
                local,
            },
            Phase::Retry(message) => VoiceCapsule::Retry(message.clone()),
            Phase::Confirm(_) => VoiceCapsule::Confirm,
            Phase::Error(message) => VoiceCapsule::Error(message.clone()),
        }))
    }
}

impl WaylandImeState {
    // Writer can defer reporting a cleared field until our first caret sync.
    // Only accept a collapsed, empty field during that initial transaction.
    pub(super) fn voice_initial_clear(&self, text: &str, cursor: u32, anchor: u32) -> bool {
        matches!(self.voice.phase, Phase::Recording)
            && self
                .voice
                .popup_deadline
                .is_some_and(|deadline| Instant::now() < deadline)
            && self.pending.has_surrounding
            && self.pending.surrounding_cursor == self.pending.surrounding_anchor
            && !self.pending.surrounding_text.is_empty()
            && text.is_empty()
            && cursor == 0
            && anchor == 0
    }

    pub fn voice_fd(&self) -> i32 {
        self.voice.stream.as_ref().map_or(-1, AsRawFd::as_raw_fd)
    }

    pub(super) fn voice_changed_context(&mut self, lost_focus: bool) {
        self.voice.moved = true;
        self.voice.preview.clear();
        if lost_focus {
            self.voice.popup_deadline = None;
            self.voice.disarm();
            if matches!(self.voice.phase, Phase::Recording) {
                self.cancel_voice();
            }
        }
    }

    pub(super) fn cancel_voice(&mut self) {
        self.voice.disarm();
        if !matches!(self.voice.phase, Phase::Idle) {
            self.voice.reset(Phase::Idle);
            self.hide_popup();
        }
    }

    // A voice shortcut is consumed here, so unlike typing it does not prompt
    // the editor to update the caret rectangle before mapping the popup.
    pub(super) fn prepare_voice_popup(&mut self) {
        if !self.active
            || (self.is_password || self.is_address)
            || self.has_active_preedit
            || matches!(self.voice.phase, Phase::Idle)
        {
            return;
        }
        let Some(im) = &self.im else { return };
        if self.pending.has_surrounding
            && self.pending.surrounding_cursor == self.pending.surrounding_anchor
        {
            // Chromium deduplicates an unchanged ("", 0, 0) preedit. Vary only
            // the preedit cursor, restoring it in the same flush. No placeholder
            // can end up in the document on cancellation or focus loss.
            im.set_preedit_string(String::new(), -1, -1);
            im.commit(self.serial);
            self.commit_preedit("", 0);
        } else {
            // Even an empty preedit can replace selected text. If the selection
            // is nonempty or unknown, only finish the input-method transaction.
            im.commit(self.serial);
        }
        let _ = self.conn.flush();
        self.voice.popup_deadline = Some(Instant::now() + POPUP_SYNC_TIMEOUT);
    }

    pub(super) fn show_voice(&mut self, qh: &QueueHandle<Self>) {
        if self.voice.popup_deadline.is_none()
            && self.active
            && !(self.is_password || self.is_address)
            && !self.has_active_preedit
            && let Some(content) = self.voice.content()
        {
            self.show_popup(&content, qh);
            if matches!(self.voice.phase, Phase::Waiting) {
                self.voice.animation_at = Some(Instant::now() + Duration::from_millis(80));
            }
        }
    }

    fn commit_voice(&mut self, text: &str) {
        self.cancel_voice();
        self.last_revision = u64::MAX;
        // Wayland limits each protocol message to 4096 bytes.
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.floor_char_boundary(3800.min(rest.len()));
            self.apply_delete_and_commit(0, &rest[..end], None);
            rest = &rest[end..];
        }
        let _ = self.client.request(&DaemonRequest::VoiceCommitted {
            session_id: self.session_id.clone(),
        });
    }

    pub fn receive_voice(&mut self, qh: &QueueHandle<Self>) {
        loop {
            let event = match self.voice.read_event() {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(_) => {
                    self.voice.reset(Phase::Error("语音连接已断开".into()));
                    break;
                }
            };
            match event {
                VoiceEvent::Level { millis, level } => {
                    self.voice.millis = millis;
                    self.voice.levels.rotate_left(1);
                    self.voice.levels[BARS - 1] = level;
                }
                VoiceEvent::Preview { text } => {
                    if !self.voice.moved
                        && matches!(self.voice.phase, Phase::Recording | Phase::Waiting)
                    {
                        self.voice.preview = text;
                    }
                }
                VoiceEvent::Transcribing => self.voice.phase = Phase::Waiting,
                VoiceEvent::Retryable { message } => self.voice.phase = Phase::Retry(message),
                VoiceEvent::Failed { message } => self.voice.reset(Phase::Error(message)),
                VoiceEvent::Text { text, same_window } => {
                    if self.voice.can_commit(
                        same_window,
                        self.active,
                        self.is_password || self.is_address,
                        self.has_active_preedit,
                    ) {
                        self.commit_voice(&text);
                    } else {
                        self.voice.reset(Phase::Confirm(text));
                    }
                }
            }
        }
        self.show_voice(qh);
    }

    fn trigger_voice(&mut self, qh: &QueueHandle<Self>) {
        match self.voice.phase {
            Phase::Recording if self.voice.config.mode == Mode::Toggle => {
                self.voice.send(VoiceCommand::Stop);
            }
            Phase::Idle | Phase::Error(_) => {
                self.active_repeat = None;
                if self.voice.start(&self.voice_socket).is_err() {
                    self.voice.reset(Phase::Error("无法连接语音服务".into()));
                }
                self.prepare_voice_popup();
            }
            _ => return,
        }
        self.show_voice(qh);
    }

    pub(super) fn voice_timer(&mut self, now: Instant, qh: &QueueHandle<Self>) {
        if self
            .voice
            .popup_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.voice.popup_deadline = None;
            self.show_voice(qh);
        }
        if self
            .voice
            .animation_at
            .is_some_and(|deadline| now >= deadline)
        {
            self.voice.animation_at = None;
            if matches!(self.voice.phase, Phase::Waiting)
                && matches!(self.popup.last_content, Some(PopupContent::Voice(_)))
            {
                self.voice.frame = (self.voice.frame + 1) % 12;
                self.show_voice(qh);
            }
        }
        if self.voice.start_at.is_some_and(|deadline| now >= deadline) {
            self.voice.start_at = None;
            if self.active && !(self.is_password || self.is_address) && !self.has_active_preedit {
                self.trigger_voice(qh);
            }
        }
    }

    pub(super) fn voice_press(&mut self, key: u32, time: u32, qh: &QueueHandle<Self>) -> bool {
        if !self.voice.config.enabled || !self.active || (self.is_password || self.is_address) {
            return false;
        }
        if key == ESC && !matches!(self.voice.phase, Phase::Idle) {
            self.cancel_voice();
            return true;
        }

        // A standalone modifier became part of an ordinary chord (e.g. Ctrl+C).
        // Replay it before the next key, and let its real release pass through.
        if let Some(modifier) = self.voice.modifier {
            self.voice.disarm();
            self.voice_keys.remove(&modifier);
            if self.voice.config.mode == Mode::Hold && matches!(self.voice.phase, Phase::Recording)
            {
                self.cancel_voice();
            }
            // A LeftAlt voice binding may be giving way to a Zeta chord.
            if modifier != EVDEV_KEY_LEFT_ALT || self.deferred_left_alt.is_none() {
                self.forward_key(time, modifier, true);
                self.forward_modifiers();
            }
        }

        let mods = self.current_modifiers();
        if key == ENTER && mods.alt && !self.has_active_preedit {
            match &self.voice.phase {
                Phase::Retry(_) => {
                    self.voice.preview.clear();
                    self.voice.send(VoiceCommand::Retry);
                }
                Phase::Confirm(text) => self.commit_voice(&text.clone()),
                _ => {
                    self.voice.moved = true;
                    return false;
                }
            }
            self.show_voice(qh);
            return true;
        }

        if self.voice.config.hotkey.matches(key, mods)
            && (!self.has_active_preedit || matches!(self.voice.phase, Phase::Recording))
            && matches!(
                self.voice.phase,
                Phase::Idle | Phase::Error(_) | Phase::Recording
            )
        {
            if matches!(key, 29 | 97 | 42 | 54 | 56 | 100) {
                self.voice.modifier = Some(key);
                if self.voice.config.mode == Mode::Hold {
                    self.voice.start_at = Some(Instant::now() + MODIFIER_HOLD);
                }
            } else {
                self.trigger_voice(qh);
            }
            return true;
        }

        // Pressing the modifiers of a toggle shortcut a second time is not editing.
        if !self.voice.config.hotkey.requires_modifier(key) {
            self.voice.moved = true;
        }
        false
    }

    pub(super) fn voice_release(&mut self, key: u32, qh: &QueueHandle<Self>) {
        let hotkey = &self.voice.config.hotkey;
        if self.voice.modifier == Some(key) {
            self.voice.disarm();
            if self.voice.config.mode == Mode::Toggle {
                self.trigger_voice(qh);
                return;
            }
        } else if key != hotkey.key() && !hotkey.requires_modifier(key) {
            return;
        }
        if self.voice.config.mode == Mode::Hold && matches!(self.voice.phase, Phase::Recording) {
            self.voice.send(VoiceCommand::Stop);
            self.show_voice(qh);
        }
    }
}

#[cfg(test)]
mod alt_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_voice_frame_waits_for_editor_or_timeout_and_never_writes_text() {
        use wayland_client::Proxy;

        let (client, mut server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let seat = registry.bind::<WlSeat, _, _>(1, 7, &qh, ());
        let manager = registry.bind::<ZwpInputMethodManagerV2, _, _>(2, 1, &qh, ());
        let im = manager.get_input_method(&seat, &qh, ());
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("voice.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut ime = WaylandImeState::new(conn.clone(), "test".into(), socket, None);
        ime.im = Some(im.clone());
        ime.compositor = Some(registry.bind(3, 5, &qh, ()));
        ime.shm = Some(registry.bind(4, 1, &qh, ()));
        ime.active = true;
        ime.pending.active = true;
        ime.serial = 42;
        ime.pending.has_surrounding = true;
        ime.pending.surrounding_text = "old".into();
        ime.pending.surrounding_cursor = 3;
        ime.pending.surrounding_anchor = 3;
        conn.flush().unwrap();

        // Inspect only input-method requests on the isolated Wayland socket.
        let mut requests = || {
            let mut bytes = Vec::new();
            let err = server.read_to_end(&mut bytes).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
            let mut data = bytes.as_slice();
            let mut names = Vec::new();
            while !data.is_empty() {
                let word =
                    |offset| u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
                let header = word(4);
                if word(0) == im.id().protocol_id() {
                    let name =
                        ZwpInputMethodV2::interface().requests[(header & 0xffff) as usize].name;
                    if name == "set_preedit_string" {
                        assert_eq!(word(8), 1); // just the terminating NUL
                        let cursor = if names.is_empty() { -1 } else { 0 };
                        assert_eq!((word(16) as i32, word(20) as i32), (cursor, cursor));
                    }
                    names.push(name);
                }
                data = &data[(header >> 16) as usize..];
            }
            names
        };
        requests();
        ime.trigger_voice(&qh);
        assert!(matches!(ime.voice.phase, Phase::Recording));
        ime.show_voice(&qh);
        assert_eq!(
            requests(),
            [
                "set_preedit_string",
                "commit",
                "set_preedit_string",
                "commit"
            ]
        );
        assert!(!ime.popup.is_visible());
        assert!(!ime.has_active_preedit);
        // Writer sometimes reports the preceding Ctrl+A, Backspace only
        // in response to the empty preedit requesting the caret rectangle.
        <WaylandImeState as Dispatch<ZwpInputMethodV2, ()>>::event(
            &mut ime,
            &im,
            zwp_input_method_v2::Event::SurroundingText {
                text: String::new(),
                cursor: 0,
                anchor: 0,
            },
            &(),
            &conn,
            &qh,
        );
        assert!(!ime.voice.moved);
        <WaylandImeState as Dispatch<ZwpInputMethodV2, ()>>::event(
            &mut ime,
            &im,
            zwp_input_method_v2::Event::Done,
            &(),
            &conn,
            &qh,
        );
        assert!(ime.popup.is_visible());
        assert_eq!(requests(), ["get_input_popup_surface"]);
        assert!(ime.voice.popup_deadline.is_none());
        ime.show_voice(&qh);
        assert!(requests().is_empty());

        let (mut service, _) = listener.accept().unwrap();
        service
            .write_all(b"{\"event\":\"preview\",\"text\":\"draft\"}\n")
            .unwrap();
        ime.receive_voice(&qh);
        assert_eq!(ime.voice.preview, "draft");
        assert!(!ime.has_active_preedit);
        assert!(requests().is_empty());
        ime.voice_changed_context(false);
        assert!(ime.voice.preview.is_empty());
        assert!(ime.voice.moved);
        service
            .write_all(b"{\"event\":\"preview\",\"text\":\"late\"}\n")
            .unwrap();
        ime.receive_voice(&qh);
        assert!(ime.voice.preview.is_empty());
        // A resize may remap the surface but must never edit the field.
        assert!(
            requests()
                .iter()
                .all(|name| *name == "get_input_popup_surface")
        );

        ime.hide_popup();
        ime.pending.surrounding_anchor = 1;
        ime.prepare_voice_popup();
        assert_eq!(requests(), ["commit"]);
        ime.voice_timer(ime.next_timer_deadline().unwrap(), &qh);
        assert!(ime.popup.is_visible());
        assert_eq!(requests(), ["get_input_popup_surface"]);

        ime.hide_popup();
        ime.pending.has_surrounding = false;
        ime.prepare_voice_popup();
        assert_eq!(requests(), ["commit"]);
        let deadline = ime.voice.popup_deadline.unwrap();
        ime.voice_changed_context(true);
        ime.voice_timer(deadline, &qh);
        assert!(!ime.popup.is_visible());
        assert!(requests().is_empty());
    }

    #[test]
    fn focus_or_typing_requires_confirmation() {
        let mut voice = Voice::default();
        assert!(voice.can_commit(true, true, false, false));
        assert!(!voice.can_commit(false, true, false, false));
        assert!(!voice.can_commit(true, false, false, false));
        assert!(!voice.can_commit(true, true, true, false));
        assert!(!voice.can_commit(true, true, false, true));
        voice.moved = true;
        assert!(!voice.can_commit(true, true, false, false));
    }

    #[test]
    fn press_release_toggle_cancel_and_password_guard() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::net::UnixListener;

        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("voice.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (client, _server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let mut ime = WaylandImeState::new(conn, "test".into(), socket, None);
        ime.active = true;
        ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
        assert!(!ime.voice_press(66, 0, &qh));
        ime.voice.config.enabled = true;
        ime.is_password = true;
        assert!(!ime.voice_press(66, 0, &qh));
        ime.is_password = false;
        ime.is_address = true;
        assert!(!ime.voice_press(66, 0, &qh));
        ime.is_address = false;
        for mode in [Mode::Hold, Mode::Toggle] {
            ime.voice.config.mode = mode;
            let key = |ime: &mut WaylandImeState, value, state| {
                ime.handle_key_event(0, value, WEnum::Value(state), &qh);
            };
            key(&mut ime, 66, KeyState::Pressed);
            assert!(matches!(ime.voice.phase, Phase::Recording));
            let (server, _) = listener.accept().unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut lines = BufReader::new(server).lines();
            let first = lines.next().unwrap().unwrap();
            assert!(matches!(
                serde_json::from_str(&first),
                Ok(DaemonRequest::VoiceStart { .. })
            ));
            key(&mut ime, 66, KeyState::Released);
            if mode == Mode::Toggle {
                assert!(matches!(ime.voice.phase, Phase::Recording));
                key(&mut ime, 66, KeyState::Pressed);
                key(&mut ime, 66, KeyState::Released);
            }
            assert!(matches!(ime.voice.phase, Phase::Waiting));
            assert_eq!(lines.next().unwrap().unwrap(), r#""stop""#);
            key(&mut ime, ESC, KeyState::Pressed);
            key(&mut ime, ESC, KeyState::Released);
            assert!(lines.next().is_none());
            assert!(matches!(ime.voice.phase, Phase::Idle));
        }
        assert!(ime.voice_press(66, 0, &qh));
        ime.voice_changed_context(true);
        assert!(matches!(ime.voice.phase, Phase::Idle));
    }

    #[test]
    fn hhkb_hotkey_and_standalone_ctrl_share_normal_chords() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("voice.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (client, _server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let mut ime = WaylandImeState::new(conn, "test".into(), socket, None);
        ime.active = true;
        ime.voice.config.enabled = true;
        let keymap = xkb::Keymap::new_from_names(
            &ime.xkb_ctx,
            "evdev",
            "pc105",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let ctrl = 1 << keymap.mod_get_index(xkb::MOD_NAME_CTRL);
        let alt = 1 << keymap.mod_get_index(xkb::MOD_NAME_ALT);
        ime.xkb_state = Some(xkb::State::new(&keymap));
        let modifiers = |ime: &mut WaylandImeState, mask| {
            ime.xkb_state
                .as_mut()
                .unwrap()
                .update_mask(mask, 0, 0, 0, 0, 0);
        };
        let key = |ime: &mut WaylandImeState, value, state| {
            ime.handle_key_event(0, value, WEnum::Value(state), &qh);
        };

        modifiers(&mut ime, ctrl);
        assert!(!ime.voice_press(57, 0, &qh));
        modifiers(&mut ime, ctrl | alt);
        key(&mut ime, 57, KeyState::Pressed);
        assert!(matches!(ime.voice.phase, Phase::Recording));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase, Phase::Waiting));
        key(&mut ime, 57, KeyState::Released);
        ime.cancel_voice();

        modifiers(&mut ime, 0);
        let mut config = ime.voice.config.clone();
        config.hotkey = "LeftCtrl".to_owned().try_into().unwrap();
        ime.handle_push_response(DaemonResponse::VoiceSettings { config }, &qh);
        key(&mut ime, 29, KeyState::Pressed);
        assert!(ime.next_timer_deadline().is_some());
        modifiers(&mut ime, ctrl);
        assert!(!ime.voice_press(46, 1, &qh)); // Ctrl+C
        assert!(ime.voice_keys.is_empty());
        ime.handle_timers(&qh);
        assert!(ime.voice.start_at.is_none() && ime.voice.stream.is_none());
        modifiers(&mut ime, 0);
        key(&mut ime, 29, KeyState::Pressed);
        ime.voice_timer(Instant::now() + MODIFIER_HOLD, &qh);
        assert!(matches!(ime.voice.phase, Phase::Recording));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase, Phase::Waiting));
        ime.cancel_voice();

        ime.voice.config.mode = Mode::Toggle;
        key(&mut ime, 29, KeyState::Pressed);
        assert!(matches!(ime.voice.phase, Phase::Idle));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase, Phase::Recording));
        key(&mut ime, 29, KeyState::Pressed);
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase, Phase::Waiting));
        assert!(!ime.voice.moved);
    }

    #[test]
    fn fragmented_result_and_cancellation() {
        let (a, mut b) = UnixStream::pair().unwrap();
        a.set_nonblocking(true).unwrap();
        let mut voice = Voice {
            stream: Some(a),
            ..Voice::default()
        };
        let mut data = serde_json::to_vec(&VoiceEvent::Text {
            text: "语音".into(),
            same_window: true,
        })
        .unwrap();
        data.push(b'\n');
        let mid = data.iter().position(|b| !b.is_ascii()).unwrap() + 1;
        b.write_all(&data[..mid]).unwrap();
        assert!(voice.read_event().unwrap().is_none());
        b.write_all(&data[mid..]).unwrap();
        assert!(
            matches!(voice.read_event().unwrap(),Some(VoiceEvent::Text{text,..}) if text=="语音")
        );
        voice.reset(Phase::Idle);
        assert_eq!(b.read(&mut [0]).unwrap(), 0);
    }
}
