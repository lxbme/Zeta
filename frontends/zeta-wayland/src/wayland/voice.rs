use super::*;
use zeta_client::input::VoiceSettings;
use zeta_frontend::voice::{Action, Phase};
use zeta_linux::physical_key;

#[cfg(test)]
use std::io::{self, Read, Write};
#[cfg(test)]
use zeta_protocol::DaemonRequest;
#[cfg(test)]
const ESC: u32 = 1;
#[cfg(test)]
const ENTER: u32 = 28;

// Clients with an unchanged cursor rectangle may not commit another text-input state.
const POPUP_SYNC_TIMEOUT: Duration = Duration::from_millis(50);

impl WaylandImeState {
    // Writer can defer reporting a cleared field until our first caret sync.
    // Only accept a collapsed, empty field during that initial transaction.
    pub(super) fn voice_initial_clear(&self, text: &str, cursor: u32, anchor: u32) -> bool {
        matches!(self.voice.phase(), Phase::Recording)
            && self
                .voice_popup_deadline
                .is_some_and(|deadline| Instant::now() < deadline)
            && self.pending.has_surrounding
            && self.pending.surrounding_cursor == self.pending.surrounding_anchor
            && !self.pending.surrounding_text.is_empty()
            && text.is_empty()
            && cursor == 0
            && anchor == 0
    }

    pub(super) fn voice_settings(&mut self, config: VoiceSettings) {
        if let Some(options) = self.client.update_voice(config) {
            self.cancel_voice();
            self.voice.config = options;
        }
    }

    pub fn voice_fd(&self) -> i32 {
        self.voice_stream
            .as_ref()
            .map_or(-1, |s| s.transport().as_raw_fd())
    }

    pub(super) fn voice_changed_context(&mut self, lost_focus: bool) {
        if lost_focus {
            self.voice_popup_deadline = None;
        }
        let action = self.voice.context_changed(lost_focus);
        self.apply_voice(action);
    }

    pub(super) fn cancel_voice(&mut self) {
        let action = self.voice.cancel();
        self.apply_voice(action);
    }

    fn apply_voice(&mut self, action: Action) {
        match action {
            Action::Start => {
                self.active_repeat = None;
                let stream = UnixStream::connect(&self.voice_socket).and_then(|stream| {
                    stream.set_nonblocking(true)?;
                    self.client.voice(stream)
                });
                match stream {
                    Ok(stream) => self.voice_stream = Some(stream),
                    Err(_) => self.voice.failed("无法连接语音服务".into(), Instant::now()),
                }
                self.prepare_voice_popup();
            }
            Action::Send(command) => {
                if !self
                    .voice_stream
                    .as_mut()
                    .is_some_and(|s| s.send(command).is_ok())
                {
                    self.voice.failed("语音连接已断开".into(), Instant::now());
                }
            }
            Action::Insert(text) => {
                self.hide_popup();
                self.commit_voice(&text);
            }
            Action::Dismiss => self.hide_popup(),
            Action::None => {}
        }
        if !self.voice.needs_stream() {
            self.voice_stream = None;
            self.voice_popup_deadline = None;
            self.voice_animation_at = None;
            self.voice_frame = 0;
        }
    }

    // A voice shortcut is consumed here, so unlike typing it does not prompt
    // the editor to update the caret rectangle before mapping the popup.
    pub(super) fn prepare_voice_popup(&mut self) {
        if !self.session.field.editable()
            || self.session.field.has_preedit
            || matches!(self.voice.phase(), Phase::Idle)
        {
            return;
        }
        let Some(im) = &self.im else { return };
        // commit_preedit dispatches input-method events during its roundtrip.
        // Arm the initial echo guard before that first response can arrive.
        self.voice_popup_deadline = Some(Instant::now() + POPUP_SYNC_TIMEOUT);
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
    }

    pub(super) fn show_voice(&mut self, qh: &QueueHandle<Self>) {
        if self.voice_popup_deadline.is_none()
            && self.session.field.editable()
            && !self.session.field.has_preedit
            && let Some(content) = self.voice.content(self.voice_frame)
        {
            self.show_popup(&content, qh);
            if matches!(self.voice.phase(), Phase::Waiting) {
                self.voice_animation_at = Some(Instant::now() + Duration::from_millis(80));
            }
        }
    }

    fn commit_voice(&mut self, text: &str) {
        self.session.invalidate();
        // Wayland limits each protocol message to 4096 bytes.
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.floor_char_boundary(3800.min(rest.len()));
            self.apply_delete_and_commit(0, &rest[..end], None);
            rest = &rest[end..];
        }
        self.client.voice_committed();
    }

    pub fn receive_voice(&mut self, qh: &QueueHandle<Self>) {
        while let Some(stream) = &mut self.voice_stream {
            let action = match stream.read_event() {
                Ok(Some(event)) => self.voice.event(event, self.session.field, Instant::now()),
                Ok(None) => break,
                Err(_) => {
                    self.voice.failed("语音连接已断开".into(), Instant::now());
                    Action::None
                }
            };
            self.apply_voice(action);
        }
        self.show_voice(qh);
    }

    pub(super) fn voice_timer(&mut self, now: Instant, qh: &QueueHandle<Self>) {
        if self
            .voice_popup_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.voice_popup_deadline = None;
            self.show_voice(qh);
        }
        if self
            .voice_animation_at
            .is_some_and(|deadline| now >= deadline)
        {
            self.voice_animation_at = None;
            if matches!(self.voice.phase(), Phase::Waiting)
                && matches!(self.popup.last_content, Some(PopupContent::Voice(_)))
            {
                self.voice_frame = (self.voice_frame + 1) % 12;
                self.show_voice(qh);
            }
        }
        let action = self.voice.tick(now, self.session.field);
        if action != Action::None {
            self.apply_voice(action);
            self.show_voice(qh);
        }
    }

    pub(super) fn voice_press(&mut self, key: u32, time: u32, qh: &QueueHandle<Self>) -> bool {
        let press = self
            .voice
            .press(self.keystroke(key), self.session.field, Instant::now());
        if press.action != Action::None {
            self.apply_voice(press.action);
            self.show_voice(qh);
        }
        if let Some(position) = press.replay
            && let Some(code) = self
                .voice_keys
                .iter()
                .copied()
                .find(|&code| physical_key(code) == position)
        {
            self.voice_keys.remove(&code);
            // Left Alt can still be deferred for a Zeta shortcut.
            if code != EVDEV_KEY_LEFT_ALT || self.deferred_left_alt.is_none() {
                self.forward_key(time, code, true);
                self.forward_modifiers();
            }
        }
        press.consumed
    }

    pub(super) fn voice_release(&mut self, key: u32, qh: &QueueHandle<Self>) {
        let action = self.voice.release(physical_key(key), self.session.field);
        if action != Action::None {
            self.apply_voice(action);
            self.show_voice(qh);
        }
    }
}

#[cfg(test)]
mod alt_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_frontend::voice::MODIFIER_HOLD;
    use zeta_types::voice::{Mode, VoiceConfig};

    #[test]
    fn writer_can_report_a_clear_during_the_first_caret_roundtrip() {
        use wayland_client::Proxy;
        let (client, mut server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let seat = registry.bind::<WlSeat, _, _>(1, 7, &qh, ());
        let manager = registry.bind::<ZwpInputMethodManagerV2, _, _>(2, 1, &qh, ());
        let im = manager.get_input_method(&seat, &qh, ());
        let id = im.id().protocol_id();
        let mut ime = WaylandImeState::new(conn, "test".into(), PathBuf::new(), None);
        ime.im = Some(im);
        ime.im_queue = Some(queue);
        ime.session.field.active = true;
        ime.pending.active = true;
        ime.pending.has_surrounding = true;
        ime.pending.surrounding_text = "old".into();
        ime.pending.surrounding_cursor = 3;
        ime.pending.surrounding_anchor = 3;
        ime.voice.config.enabled = true;
        ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
        assert_eq!(
            ime.voice
                .press(ime.keystroke(66), ime.session.field, Instant::now())
                .action,
            Action::Start
        );

        // Send surrounding_text("", 0, 0) in the same batch as wl_callback.done,
        // while prepare_voice_popup is still inside commit_preedit.
        let compositor = std::thread::spawn(move || {
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            loop {
                let mut header = [0; 8];
                server.read_exact(&mut header).unwrap();
                let object = u32::from_ne_bytes(header[..4].try_into().unwrap());
                let message = u32::from_ne_bytes(header[4..].try_into().unwrap());
                let mut args = vec![0; (message >> 16) as usize - 8];
                server.read_exact(&mut args).unwrap();
                if object == 1 && message & 0xffff == 0 {
                    let callback = u32::from_ne_bytes(args.try_into().unwrap());
                    let op = ZwpInputMethodV2::interface()
                        .events
                        .iter()
                        .position(|e| e.name == "surrounding_text")
                        .unwrap() as u32;
                    let events = [id, (24 << 16) | op, 1, 0, 0, 0, callback, 12 << 16, 42];
                    server
                        .write_all(&events.map(u32::to_ne_bytes).concat())
                        .unwrap();
                    return server;
                }
            }
        });
        ime.prepare_voice_popup();
        let _socket = compositor.join().unwrap();
        assert_eq!(ime.pending.surrounding_text, "");
        assert!(!ime.voice.moved());
    }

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
        ime.session.field.active = true;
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
        ime.voice.config.enabled = true;
        ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
        assert!(ime.voice_press(66, 0, &qh));
        assert!(matches!(ime.voice.phase(), Phase::Recording));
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
        assert!(!ime.session.field.has_preedit);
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
        assert!(!ime.voice.moved());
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
        assert!(ime.voice_popup_deadline.is_none());
        ime.show_voice(&qh);
        assert!(requests().is_empty());

        let (mut service, _) = listener.accept().unwrap();
        service
            .write_all(b"{\"event\":\"preview\",\"text\":\"draft\"}\n")
            .unwrap();
        ime.receive_voice(&qh);
        assert_eq!(ime.voice.preview(), "draft");
        assert!(!ime.session.field.has_preedit);
        assert!(requests().is_empty());
        ime.voice_changed_context(false);
        assert!(ime.voice.preview().is_empty());
        assert!(ime.voice.moved());
        service
            .write_all(b"{\"event\":\"preview\",\"text\":\"late\"}\n")
            .unwrap();
        ime.receive_voice(&qh);
        assert!(ime.voice.preview().is_empty());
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
        let deadline = ime.voice_popup_deadline.unwrap();
        ime.voice_changed_context(true);
        ime.voice_timer(deadline, &qh);
        assert!(!ime.popup.is_visible());
        assert!(requests().is_empty());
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
        ime.session.field.active = true;
        ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
        assert!(!ime.voice_press(66, 0, &qh));
        ime.voice.config.enabled = true;
        ime.session.field.is_password = true;
        assert!(!ime.voice_press(66, 0, &qh));
        ime.session.field.is_password = false;
        ime.session.field.is_address = true;
        assert!(!ime.voice_press(66, 0, &qh));
        ime.session.field.is_address = false;
        for mode in [Mode::Hold, Mode::Toggle] {
            ime.voice.config.mode = mode;
            let key = |ime: &mut WaylandImeState, value, state| {
                ime.handle_key_event(0, value, WEnum::Value(state), &qh);
            };
            key(&mut ime, 66, KeyState::Pressed);
            assert!(matches!(ime.voice.phase(), Phase::Recording));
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
                assert!(matches!(ime.voice.phase(), Phase::Recording));
                key(&mut ime, 66, KeyState::Pressed);
                key(&mut ime, 66, KeyState::Released);
            }
            assert!(matches!(ime.voice.phase(), Phase::Waiting));
            assert_eq!(lines.next().unwrap().unwrap(), r#""stop""#);
            key(&mut ime, ESC, KeyState::Pressed);
            key(&mut ime, ESC, KeyState::Released);
            assert!(lines.next().is_none());
            assert!(matches!(ime.voice.phase(), Phase::Idle));
        }
        assert!(ime.voice_press(66, 0, &qh));
        ime.voice_changed_context(true);
        assert!(matches!(ime.voice.phase(), Phase::Idle));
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
        ime.session.field.active = true;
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
        assert!(matches!(ime.voice.phase(), Phase::Recording));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase(), Phase::Waiting));
        key(&mut ime, 57, KeyState::Released);
        ime.cancel_voice();

        modifiers(&mut ime, 0);
        let mut config = VoiceConfig {
            enabled: true,
            ..Default::default()
        };
        config.hotkey = "LeftCtrl".to_owned().try_into().unwrap();
        ime.handle_push_response(
            Push::try_from(zeta_protocol::DaemonResponse::VoiceSettings { config }).unwrap(),
            &qh,
        );
        key(&mut ime, 29, KeyState::Pressed);
        assert!(ime.next_timer_deadline().is_some());
        modifiers(&mut ime, ctrl);
        assert!(!ime.voice_press(46, 1, &qh)); // Ctrl+C
        assert!(ime.voice_keys.is_empty());
        ime.handle_timers(&qh);
        assert!(ime.voice.deadline().is_none() && ime.voice_stream.is_none());
        modifiers(&mut ime, 0);
        key(&mut ime, 29, KeyState::Pressed);
        ime.voice_timer(Instant::now() + MODIFIER_HOLD, &qh);
        assert!(matches!(ime.voice.phase(), Phase::Recording));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase(), Phase::Waiting));
        ime.cancel_voice();

        ime.voice.config.mode = Mode::Toggle;
        key(&mut ime, 29, KeyState::Pressed);
        assert!(matches!(ime.voice.phase(), Phase::Idle));
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase(), Phase::Recording));
        key(&mut ime, 29, KeyState::Pressed);
        key(&mut ime, 29, KeyState::Released);
        assert!(matches!(ime.voice.phase(), Phase::Waiting));
        assert!(!ime.voice.moved());
    }
}
