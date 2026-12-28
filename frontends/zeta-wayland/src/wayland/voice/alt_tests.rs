use super::*;
use KeyState::{Pressed, Released};
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use wayland_client::Proxy;
use zeta_protocol::DaemonResponse;
use zeta_types::{EngineAction, keysym};

const LEFT_ALT: u32 = 56;
const RIGHT_ALT: u32 = 100;
const F: u32 = 33;

#[derive(Debug, PartialEq)]
enum Event {
    Key(u32, KeyState),
    Mods(u32),
}
use Event::{Key, Mods};

struct Keyboard {
    ime: WaylandImeState,
    qh: QueueHandle<WaylandImeState>,
    server: UnixStream,
    alt: u32,
    editor_requests: Vec<&'static str>,
}

impl Keyboard {
    fn new() -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let seat = registry.bind::<WlSeat, _, _>(1, 7, &qh, ());
        let im = registry.bind::<ZwpInputMethodManagerV2, _, _>(2, 1, &qh, ());
        let vk = registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(3, 1, &qh, ());
        let mut ime = WaylandImeState::new(conn, "test".into(), PathBuf::new(), None);
        let im = im.get_input_method(&seat, &qh, ());
        ime.grab = Some(im.grab_keyboard(&qh, ()));
        ime.im = Some(im);
        ime.vk = Some(vk.create_virtual_keyboard(&seat, &qh, ()));
        ime.session.field.active = true;
        ime.session.virtual_backspace = true;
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
        let alt = 1 << keymap.mod_get_index(xkb::MOD_NAME_ALT);
        ime.xkb_state = Some(xkb::State::new(&keymap));
        Self {
            ime,
            qh,
            server,
            alt,
            editor_requests: Vec::new(),
        }
    }

    fn key(&mut self, key: u32, state: KeyState) {
        self.ime
            .handle_key_event(1, key, WEnum::Value(state), &self.qh);
        if matches!(key, LEFT_ALT | RIGHT_ALT) {
            let event = zwp_input_method_keyboard_grab_v2::Event::Modifiers {
                serial: 1,
                mods_depressed: if state == Pressed { self.alt } else { 0 },
                mods_latched: 0,
                mods_locked: 0,
                group: 0,
            };
            let grab = self.ime.grab.clone().unwrap();
            let conn = self.ime.conn.clone();
            WaylandImeState::event(&mut self.ime, &grab, event, &(), &conn, &self.qh);
        }
    }

    // Inspect actual virtual-keyboard requests, including modifier restores.
    fn events(&mut self) -> Vec<Event> {
        self.ime.conn.flush().unwrap();
        let mut bytes = Vec::new();
        let err = self.server.read_to_end(&mut bytes).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        let mut data = bytes.as_slice();
        let mut events = Vec::new();
        while !data.is_empty() {
            let word = |offset| u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            let header = word(4);
            if word(0) == self.ime.im.as_ref().unwrap().id().protocol_id() {
                let req = &ZwpInputMethodV2::interface().requests[(header & 0xffff) as usize];
                if matches!(
                    req.name,
                    "commit" | "commit_string" | "delete_surrounding_text" | "set_preedit_string"
                ) {
                    self.editor_requests.push(req.name);
                }
            }
            if word(0) == self.ime.vk.as_ref().unwrap().id().protocol_id() {
                let req = &ZwpVirtualKeyboardV1::interface().requests[(header & 0xffff) as usize];
                events.push(match req.name {
                    "key" => Key(word(12), KeyState::try_from(word(16)).unwrap()),
                    "modifiers" => Mods(word(8)),
                    _ => panic!("unexpected request {}", req.name),
                });
            }
            data = &data[(header >> 16) as usize..];
        }
        events
    }

    fn assert_no_shortcut(&mut self) {
        let events = self.events();
        assert!(events.iter().all(|e| *e == Mods(0)), "{events:?}");
    }
}

#[test]
fn bare_left_alt_and_voice_confirmation_never_reach_the_menu() {
    let mut kb = Keyboard::new();
    kb.key(LEFT_ALT, Pressed);
    kb.key(LEFT_ALT, Released);
    kb.assert_no_shortcut();

    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "RightAlt".to_owned().try_into().unwrap();
    let now = Instant::now();
    let field = kb.ime.session.field;
    kb.ime.voice.config.mode = zeta_types::voice::Mode::Toggle;
    kb.ime.voice.press(kb.ime.keystroke(RIGHT_ALT), field, now);
    kb.ime
        .voice
        .release(zeta_types::input::PhysicalKey::RightAlt, field);
    kb.ime.voice.event(
        zeta_types::input::VoiceEvent::Text {
            text: "hello".into(),
            same_window: false,
        },
        field,
        now,
    );
    assert!(matches!(kb.ime.voice.phase(), Phase::Confirm(_)));
    kb.key(LEFT_ALT, Pressed);
    kb.key(ENTER, Pressed);
    assert!(matches!(kb.ime.voice.phase(), Phase::Idle));
    kb.key(LEFT_ALT, Released);
    kb.key(ENTER, Released);
    kb.assert_no_shortcut();

    kb.key(RIGHT_ALT, Pressed);
    assert_eq!(
        kb.ime.voice.modifier(),
        Some(zeta_types::input::PhysicalKey::RightAlt)
    );
    kb.key(RIGHT_ALT, Released);
    assert!(kb.ime.voice.modifier().is_none());
    kb.assert_no_shortcut();
}

#[test]
fn consumed_alt_chords_keep_alt_private_until_a_real_app_shortcut() {
    let mut kb = Keyboard::new();
    // Even a voice binding on this same key must defer to the chord.
    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "LeftAlt".to_owned().try_into().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    kb.ime.client = InputClient::new(path, "test".into());
    let daemon = std::thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        for expected in [keysym::RETURN, keysym::BACKSPACE, b'f' as u32] {
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let DaemonRequest::KeyEvent {
                keyval, modifiers, ..
            } = serde_json::from_str(&line).unwrap()
            else {
                panic!()
            };
            assert_eq!(keyval, expected);
            assert!(modifiers.alt);
            let action = if expected == b'f' as u32 {
                serde_json::json!({"type": "pass_through", "mode_badge": ""})
            } else {
                serde_json::json!({"type": "commit", "mode_badge": "", "text": "ok", "delete_before_chars": 1})
            };
            writeln!(
                stream.get_mut(),
                "{}",
                serde_json::json!({"op": "action", "action": action, "chromium_client": true})
            )
            .unwrap();
        }
    });

    kb.key(LEFT_ALT, Pressed);
    for key in [ENTER, EVDEV_KEY_BACKSPACE] {
        kb.key(key, Pressed);
        assert!(kb.ime.grabbed_keys.contains(&key));
        assert_eq!(kb.ime.vk_mods.0 & kb.alt, 0);
        kb.key(key, Released);
        // Only the plain replacement Backspace pair should reach the editor.
        assert_eq!(
            kb.events(),
            [
                Key(EVDEV_KEY_BACKSPACE, Pressed),
                Key(EVDEV_KEY_BACKSPACE, Released)
            ]
        );
    }
    kb.key(F, Pressed);
    kb.key(F, Released);
    kb.key(LEFT_ALT, Released);
    assert_eq!(
        kb.events(),
        [
            Key(LEFT_ALT, Pressed),
            Mods(kb.alt),
            Key(F, Pressed),
            Key(F, Released),
            Key(LEFT_ALT, Released),
            Mods(0)
        ]
    );
    daemon.join().unwrap();
}

#[test]
fn left_alt_stays_native_outside_chromium_text_input() {
    for (active, chromium, password, address) in [
        (false, true, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
    ] {
        let mut kb = Keyboard::new();
        kb.ime.session.field.active = active;
        kb.ime.session.virtual_backspace = chromium;
        kb.ime.session.field.is_password = password;
        kb.ime.session.field.is_address = address;
        kb.key(LEFT_ALT, Pressed);
        assert_eq!(kb.events(), [Key(LEFT_ALT, Pressed), Mods(kb.alt)]);
        kb.key(LEFT_ALT, Released);
        assert_eq!(kb.events(), [Key(LEFT_ALT, Released), Mods(0)]);
    }
}

#[test]
fn focus_change_does_not_send_an_unmatched_alt_release() {
    let mut kb = Keyboard::new();
    kb.key(LEFT_ALT, Pressed);
    kb.ime.session.field.active = false;
    kb.key(LEFT_ALT, Released);
    kb.assert_no_shortcut();

    kb.key(LEFT_ALT, Pressed);
    kb.ime.session.field.active = true;
    kb.key(LEFT_ALT, Released);
    assert_eq!(
        kb.events(),
        [
            Key(LEFT_ALT, Pressed),
            Mods(kb.alt),
            Key(LEFT_ALT, Released),
            Mods(0)
        ]
    );
}

#[test]
fn alt_shortcuts_fail_open_without_a_daemon() {
    let mut kb = Keyboard::new();
    kb.key(LEFT_ALT, Pressed);
    kb.key(ENTER, Pressed);
    kb.key(ENTER, Released);
    kb.key(LEFT_ALT, Released);
    assert_eq!(
        kb.events(),
        [
            Key(LEFT_ALT, Pressed),
            Mods(kb.alt),
            Key(ENTER, Pressed),
            Key(ENTER, Released),
            Key(LEFT_ALT, Released),
            Mods(0)
        ]
    );
}

#[test]
fn collecting_an_edited_range_never_changes_the_editor() {
    check_picker_collection(false);
}

#[test]
fn chromium_picker_requests_fresh_context_without_resending_the_edit() {
    check_picker_collection(true);
}

fn check_picker_collection(chromium_client: bool) {
    use zeta_protocol::{
        CollectionOffer, PersonalKey, PersonalLanguage, PersonalReply, PersonalResult,
    };
    let mut kb = Keyboard::new();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    kb.ime.client = InputClient::new(path, "test".into());
    let registry = kb.ime.conn.display().get_registry(&kb.qh, ());
    kb.ime.compositor = Some(registry.bind(4, 5, &kb.qh, ()));
    kb.ime.shm = Some(registry.bind(5, 1, &kb.qh, ()));
    std::sync::Arc::make_mut(&mut kb.ime.popup.theme.snapshot)
        .doc
        .base
        .show_shortcut_hints = true;
    kb.ime.pending.active = true;
    kb.ime.pending.ordinary_text = true;
    kb.ime.pending.has_surrounding = true;
    kb.ime.session.context.before = Some(String::new());

    let server = std::thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        stream
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut request = |response: DaemonResponse| {
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            writeln!(
                stream.get_mut(),
                "{}",
                serde_json::to_string(&response).unwrap()
            )
            .unwrap();
            serde_json::from_str::<DaemonRequest>(&line).unwrap()
        };
        let action = EngineAction::UpdatePreedit {
            revision: 1,
            composition: Some("林钰  mo".into()),
            preedit: String::new(),
            cursor: 0,
            candidates: vec![zeta_types::Candidate {
                text: "墨".into(),
                raw_input: "mo".into(),
                lang: zeta_types::CandidateLang::Chinese,
                score: 1.,
                source: zeta_types::CandidateSource::Rime,
                comment: None,
            }],
            selected_index: 0,
            mode_badge: String::new(),
            llm_trigger: None,
            hint: None,
        };
        let collection = CollectionOffer {
            token: "verified".into(),
            key: PersonalKey {
                lang: PersonalLanguage::Chinese,
                text: "林钰墨".into(),
                reading: vec!["lin".into(), "yu".into(), "mo".into()],
            },
        };
        assert!(matches!(
            request(DaemonResponse::Action {
                action,
                picker_layout: None,
                collection: Some(collection),
                learning_token: None,
                chromium_client,
            }),
            DaemonRequest::KeyEvent {
                keyval: keysym::TAB,
                learning_receipts: true,
                ..
            }
        ));
        for (reading, result) in [
            ("yx", PersonalResult::Invalid),
            ("yu", PersonalResult::Saved),
        ] {
            let reply = PersonalReply {
                result,
                status: None,
                entries: vec![],
                next: None,
            };
            let DaemonRequest::CollectCandidate {
                session_id,
                token,
                key,
            } = request(DaemonResponse::Personal(reply))
            else {
                panic!("editor key leaked out of the picker")
            };
            assert_eq!(session_id, "test");
            assert_eq!(token, "verified");
            assert_eq!(key.text, "钰");
            assert_eq!(key.reading, [reading]);
        }
    });
    let tap = |kb: &mut Keyboard, code| {
        kb.key(code, Pressed);
        kb.key(code, Released);
    };
    let shortcut = |kb: &mut Keyboard| {
        let xkb = kb.ime.xkb_state.as_mut().unwrap();
        let map = xkb.get_keymap();
        let mask = (1 << map.mod_get_index(xkb::MOD_NAME_CTRL))
            | (1 << map.mod_get_index(xkb::MOD_NAME_SHIFT));
        xkb.update_mask(mask, 0, 0, 0, 0, 0);
        tap(kb, 31);
        kb.ime
            .xkb_state
            .as_mut()
            .unwrap()
            .update_mask(0, 0, 0, 0, 0, 0);
    };
    let heading = |kb: &Keyboard| {
        let Some(PopupContent::Candidates {
            composition: Some(text),
            ..
        }) = &kb.ime.popup.last_content
        else {
            panic!("no picker heading")
        };
        text.clone()
    };
    tap(&mut kb, 15);
    assert!(kb.events().is_empty());
    if chromium_client {
        assert_eq!(kb.editor_requests, ["commit"]);
        kb.editor_requests.clear();
    }
    assert!(heading(&kb).contains("Ctrl+Shift+S"));
    shortcut(&mut kb);
    assert!(heading(&kb).contains("林钰墨  lin yu mo"));
    tap(&mut kb, ESC);
    assert!(heading(&kb).contains("Ctrl+Shift+S"));
    shortcut(&mut kb);
    for code in [106, 103, 19, ENTER] {
        // Right, Up, R, empty reading
        tap(&mut kb, code);
    }
    assert!(heading(&kb).contains("每字一个音节"));
    for code in [21, 45, ENTER] {
        // yx
        tap(&mut kb, code);
    }
    assert!(heading(&kb).contains("读音无效"));
    for code in [14, 22, ENTER] {
        // Backspace, u
        tap(&mut kb, code);
    }
    server.join().unwrap();
    assert!(heading(&kb).contains("已收录并保存"));
    assert!(kb.ime.collection.is_none());
    assert!(kb.ime.active_repeat.is_none());
    assert!(kb.events().is_empty());
    assert!(kb.editor_requests.is_empty());
}
