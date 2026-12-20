use super::*;
use KeyState::{Pressed, Released};
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use wayland_client::Proxy;

const LEFT_ALT: u32 = 56;
const RIGHT_ALT: u32 = 100;
const F: u32 = 33;

#[derive(Debug, PartialEq)]
enum Event {
    Key(u32, KeyState),
    Mods(u32),
}
use Event::{Key, Mods};

fn pack(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|n| n.to_ne_bytes()).collect()
}

fn im_event_code(name: &str) -> u32 {
    ZwpInputMethodV2::interface()
        .events
        .iter()
        .position(|e| e.name == name)
        .unwrap() as u32
}

fn answer_sync(socket: &mut UnixStream, mut bytes: Vec<u8>) {
    let mut sync = [0; 12];
    socket.read_exact(&mut sync).unwrap();
    assert_eq!(&sync[..8], &pack(&[1, 12 << 16]));
    bytes.extend(&sync[8..]);
    bytes.extend(pack(&[12 << 16, 0]));
    socket.write_all(&bytes).unwrap();
}

struct Keyboard {
    ime: WaylandImeState,
    queue: Option<wayland_client::EventQueue<WaylandImeState>>,
    qh: QueueHandle<WaylandImeState>,
    server: UnixStream,
    alt: u32,
    im_requests: Vec<(&'static str, Vec<u8>)>,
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
        ime.active = true;
        ime.pending.active = true;
        ime.field = Field::Ordinary;
        ime.pending.field = Field::Ordinary;
        ime.chromium_client = true;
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
        let mut kb = Self {
            ime,
            queue: Some(queue),
            qh,
            server,
            alt,
            im_requests: vec![],
        };
        assert!(kb.events().is_empty());
        assert_eq!(kb.im_requests.pop().unwrap().0, "grab_keyboard");
        kb
    }

    fn im_event(&mut self, event: zwp_input_method_v2::Event) {
        let im = self.ime.im.clone().unwrap();
        let conn = self.ime.conn.clone();
        WaylandImeState::event(&mut self.ime, &im, event, &(), &conn, &self.qh);
    }

    fn echo(&mut self, text: &str, cursor: u32, anchor: u32) {
        self.im_event(zwp_input_method_v2::Event::SurroundingText {
            text: text.into(),
            cursor,
            anchor,
        });
        self.im_event(zwp_input_method_v2::Event::Done);
    }

    fn content_type(&mut self, purpose: ContentPurpose, hint: ContentHint) {
        self.im_event(zwp_input_method_v2::Event::ContentType {
            hint: WEnum::Value(hint),
            purpose: WEnum::Value(purpose),
        });
    }

    fn assert_direct(&mut self, keys: &[u32]) {
        let before = self.ime.uncertain_presses;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        self.ime.client = DaemonClient::new(path);
        for &key in keys {
            self.queue_pair(key);
        }
        self.ime.drain_keyboard(&self.qh);
        let expected = keys
            .iter()
            .flat_map(|&code| [Key(code, Pressed), Key(code, Released)])
            .collect::<Vec<_>>();
        assert_eq!(self.events(), expected);
        assert!(self.im_requests.is_empty());
        assert!(self.ime.active_repeat.is_none());
        assert_eq!(self.ime.uncertain_presses, before);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        self.ime.client = DaemonClient::new(PathBuf::new());
    }

    fn compositor(
        &self,
        run: impl FnOnce(&mut UnixStream) + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let mut socket = self.server.try_clone().unwrap();
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        std::thread::spawn(move || {
            run(&mut socket);
            socket.set_nonblocking(true).unwrap();
        })
    }

    // Place each batch and its wl_callback.done in one read. A batch that
    // blocks on the daemon cannot observe the next one without another sync.
    fn sync_batches(&self, batches: Vec<Vec<u8>>) -> std::thread::JoinHandle<()> {
        self.compositor(move |socket| {
            for bytes in batches {
                answer_sync(socket, bytes);
            }
        })
    }

    // Inject a genuine IM-v2 event during the sync immediately after IPC,
    // before the delayed reply is allowed to touch the widget.
    fn change_during_reply(&mut self, code: u32, text: &str, cursor: u32, anchor: u32) {
        let id = self.ime.im.as_ref().unwrap().id().protocol_id();
        let mut bytes = vec![];
        let size = (text.len() + 1).next_multiple_of(4);
        bytes.extend(pack(&[
            id,
            (((20 + size) as u32) << 16) | im_event_code("surrounding_text"),
            (text.len() + 1) as u32,
        ]));
        bytes.extend(text.as_bytes());
        bytes.resize(12 + size, 0);
        bytes.extend(pack(&[
            cursor,
            anchor,
            id,
            (8 << 16) | im_event_code("done"),
        ]));
        let compositor = self.sync_batches(vec![bytes]);
        self.ime.im_queue = self.queue.take();
        self.key(code, Pressed);
        self.queue = self.ime.im_queue.take();
        self.key(code, Released);
        compositor.join().unwrap();
    }

    fn queue_key(&mut self, key: u32, state: KeyState) {
        let grab = self.ime.grab.clone().unwrap();
        let conn = self.ime.conn.clone();
        let event = zwp_input_method_keyboard_grab_v2::Event::Key {
            serial: 42,
            time: 1,
            key,
            state: WEnum::Value(state),
        };
        WaylandImeState::event(&mut self.ime, &grab, event, &(), &conn, &self.qh);
    }

    fn queue_pair(&mut self, key: u32) {
        self.queue_key(key, Pressed);
        self.queue_key(key, Released);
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
            self.ime.drain_keyboard(&self.qh);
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
            if word(0) == self.ime.vk.as_ref().unwrap().id().protocol_id() {
                let req = &ZwpVirtualKeyboardV1::interface().requests[(header & 0xffff) as usize];
                events.push(match req.name {
                    "key" => Key(word(12), KeyState::try_from(word(16)).unwrap()),
                    "modifiers" => Mods(word(8)),
                    _ => panic!("unexpected request {}", req.name),
                });
            }
            if word(0) == self.ime.im.as_ref().unwrap().id().protocol_id() {
                let name = ZwpInputMethodV2::interface().requests[(header & 0xffff) as usize].name;
                self.im_requests
                    .push((name, data[8..(header >> 16) as usize].to_vec()));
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

fn serve(
    kb: &mut Keyboard,
    count: usize,
    reply: impl Fn(zeta_protocol::VerifiedKey) -> serde_json::Value + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    kb.ime.client = DaemonClient::new(path);
    let chromium = kb.ime.chromium_client;
    std::thread::spawn(move || {
        let _tmp = tmp;
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        stream
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        assert!(matches!(
            serde_json::from_str(&line).unwrap(),
            DaemonRequest::Ping
        ));
        let pong = DaemonResponse::Pong {
            protocol_version: 1,
            version: "test".into(),
            pinyin_engine: "mock".into(),
            llm_profile: String::new(),
            verified_edits_v1: true,
            daemon_epoch: Some(7),
        };
        writeln!(
            stream.get_mut(),
            "{}",
            serde_json::to_string(&pong).unwrap()
        )
        .unwrap();
        for _ in 0..count {
            line.clear();
            stream.read_line(&mut line).unwrap();
            let DaemonRequest::VerifiedKey(input) = serde_json::from_str(&line).unwrap() else {
                panic!()
            };
            let mut response = serde_json::json!({
                "op": "edit_reply", "chromium_client": chromium, "preserved_boundary": false,
                "id": {
                    "daemon_epoch": input.daemon_epoch, "session_id": input.session_id,
                    "focus_epoch": input.focus_epoch, "op_seq": input.seq,
                    "composition_id": input.seq, "revision": input.seq,
                }
            });
            response
                .as_object_mut()
                .unwrap()
                .extend(reply(input).as_object().unwrap().clone());
            writeln!(stream.get_mut(), "{response}").unwrap();
        }
    })
}

#[test]
fn delivery_same_widget_privacy_change_preserves_queued_keys_without_ipc() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    let target = kb.ime.target_epoch;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    for (code, purpose) in [(57, ContentPurpose::Password), (F, ContentPurpose::Normal)] {
        kb.queue_pair(code);
        kb.ime.client = DaemonClient::new(PathBuf::new());
        kb.im_event(ContentType {
            hint: WEnum::Value(ContentHint::empty()),
            purpose: WEnum::Value(purpose),
        });
        kb.im_event(Done);
        kb.ime.client = DaemonClient::new(path.clone());
        kb.ime.drain_keyboard(&kb.qh);
        assert_eq!(kb.events(), [Key(code, Pressed), Key(code, Released)]);
        assert_eq!(kb.ime.target_epoch, target);
        assert_eq!(kb.ime.uncertain_presses, 0);
        assert!(kb.im_requests.is_empty());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn delivery_same_widget_private_transition_after_ipc_keeps_raw_and_press() {
    let mut kb = Keyboard::new();
    let target = kb.ime.target_epoch;
    kb.ime.queue_preedit("ni", 2);
    assert!(kb.events().is_empty());
    kb.im_requests.clear();
    let id = kb.ime.im.as_ref().unwrap().id().protocol_id();
    let compositor = kb.sync_batches(vec![
        pack(&[
            id,
            (16 << 16) | im_event_code("content_type"),
            ContentHint::SensitiveData.bits(),
            ContentPurpose::Normal as u32,
            id,
            (8 << 16) | im_event_code("done"),
        ]),
        vec![],
    ]);
    kb.ime.im_queue = kb.queue.take();
    // The old request lost its reply during the switch. Its physical
    // boundary must be delivered to the same widget without another RPC.
    assert!(!kb.ime.check_target(target, 1, 57, None));
    compositor.join().unwrap();
    kb.key(57, Released);
    assert_eq!(kb.events(), [Key(57, Pressed), Key(57, Released)]);
    assert_eq!(kb.ime.uncertain_presses, 0);
    assert_eq!(
        kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
        ["set_preedit_string", "commit_string", "commit"]
    );
    assert_eq!(&kb.im_requests[1].1[4..7], b"ni\0");
    assert!(kb.ime.preedit_text.is_empty());
    kb.key(F, Pressed);
    kb.key(F, Released);
    assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
    assert_eq!(kb.im_requests.len(), 3);
}

#[test]
fn delivery_rechecks_every_focus_request_before_flushing_raw_on_redraw() {
    for changes in [2, 6] {
        verify_focus_batches(changes, false);
    }
}

#[test]
fn delivery_rechecks_every_focus_request_before_flushing_raw_on_blur() {
    for changes in [2, 6] {
        verify_focus_batches(changes, true);
    }
}

fn verify_focus_batches(changes: u32, blur: bool) {
    let mut kb = Keyboard::new();
    kb.ime.queue_preedit("ni", 2);
    assert!(kb.events().is_empty());
    kb.im_requests.clear();
    let id = kb.ime.im.as_ref().unwrap().id().protocol_id();
    let event = |name| pack(&[id, (8 << 16) | im_event_code(name)]);
    let mut batches = vec![];
    for i in 0..changes {
        let purpose = if i % 2 == 0 {
            ContentPurpose::Password
        } else {
            ContentPurpose::Normal
        };
        let mut batch = pack(&[
            id,
            (16 << 16) | im_event_code("content_type"),
            0,
            purpose as u32,
        ]);
        batch.extend(event("done"));
        if i == 0 {
            let grab = kb.ime.grab.as_ref().unwrap().id().protocol_id();
            let key = ZwpInputMethodKeyboardGrabV2::interface()
                .events
                .iter()
                .position(|e| e.name == "key")
                .unwrap() as u32;
            for state in [Pressed, Released] {
                batch.extend(pack(&[grab, (24 << 16) | key, 42, 1, F, state as u32]));
            }
        }
        batches.push(batch);
    }
    if blur {
        // Reset and the next FocusIn each block on their own request.
        batches.push([event("deactivate"), event("done")].concat());
        batches.push(
            [
                event("activate"),
                pack(&[id, (16 << 16) | im_event_code("content_type"), 0, 0]),
                event("done"),
            ]
            .concat(),
        );
        batches.push(vec![]);
    } else {
        batches.push(event("done"));
    }
    let compositor = kb.sync_batches(batches);
    kb.ime.im_queue = kb.queue.take();
    kb.ime.dispatch_im(true);
    compositor.join().unwrap();
    kb.ime.drain_keyboard(&kb.qh);
    if blur {
        assert!(kb.events().is_empty());
        assert_eq!(kb.ime.uncertain_presses, 1);
        assert!(kb.im_requests.is_empty());
    } else {
        assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
        assert_eq!(kb.ime.uncertain_presses, 0);
        assert_eq!(
            kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["set_preedit_string", "commit_string", "commit"]
        );
        assert_eq!(&kb.im_requests[1].1[4..7], b"ni\0");
        assert_eq!(kb.im_requests[2].1, (changes + 1).to_ne_bytes());
    }
}

#[test]
fn delivery_queued_type_changes_flush_public_raw_once_at_final_serial_or_cancel_on_blur() {
    use zwp_input_method_v2::Event::*;
    for blur in [false, true] {
        let mut kb = Keyboard::new();
        kb.ime.queue_preedit("ni", 2);
        assert!(kb.events().is_empty());
        kb.im_requests.clear();
        kb.im_event(ContentType {
            hint: WEnum::Value(ContentHint::empty()),
            purpose: WEnum::Value(ContentPurpose::Password),
        });
        kb.im_event(Done);
        kb.queue_pair(F);
        // The outer dispatcher still owns the queue. A nested call cannot
        // release the preview at the first Done's serial.
        assert!(!kb.ime.dispatch_im(true));
        assert!(kb.events().is_empty());
        assert!(kb.im_requests.is_empty());
        if blur {
            kb.im_event(Deactivate);
            kb.im_event(Done);
            kb.im_event(Activate);
            kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        } else {
            kb.im_event(ContentType {
                hint: WEnum::Value(ContentHint::empty()),
                purpose: WEnum::Value(ContentPurpose::Normal),
            });
        }
        kb.im_event(Done);
        kb.ime.drain_keyboard(&kb.qh);
        if blur {
            assert!(kb.events().is_empty());
            assert_eq!(kb.ime.uncertain_presses, 1);
            assert!(kb.im_requests.is_empty());
        } else {
            assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
            assert_eq!(kb.ime.uncertain_presses, 0);
            assert_eq!(
                kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
                ["set_preedit_string", "commit_string", "commit"]
            );
            assert_eq!(&kb.im_requests[1].1[4..7], b"ni\0");
            assert_eq!(kb.im_requests[2].1, kb.ime.serial.to_ne_bytes());
        }
    }
}

#[test]
fn delivery_selected_boundary_starts_temporary_preedit_with_the_next_letter() {
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    kb.echo("LXR", 3, 3);
    let daemon = serve(&mut kb, 5, |input| {
        if input.seq <= 2 {
            assert!(!input.evidence.temporary_preedit);
            return serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}});
        }
        assert!(input.evidence.temporary_preedit);
        assert_eq!(input.evidence.completed_boundary, input.seq == 3);
        preview(&"hao"[..input.seq as usize - 2])
    });
    for (code, text) in [(49, "LXRn"), (23, "LXRni")] {
        kb.key(code, Pressed);
        kb.key(code, Released);
        assert_eq!(kb.events(), [Key(code, Pressed), Key(code, Released)]);
        kb.echo(text, text.len() as u32, text.len() as u32);
    }
    kb.echo("LXRni", 1, 2);
    kb.key(57, Pressed);
    kb.key(57, Released);
    assert_eq!(kb.events(), [Key(57, Pressed), Key(57, Released)]);
    assert!(kb.im_requests.is_empty());
    kb.echo("L Rni", 2, 2);
    for code in [35, 30, 24] {
        kb.key(code, Pressed);
        kb.key(code, Released);
    }
    daemon.join().unwrap();
    assert!(kb.events().is_empty());
    assert_eq!(kb.ime.preedit_text, "hao");
}

const BACKSPACE: u32 = EVDEV_KEY_BACKSPACE;
const SPACE: u32 = 57;

impl Keyboard {
    fn physical(&mut self, code: u32) {
        self.queue_pair(code);
        self.ime.drain_keyboard(&self.qh);
        assert_eq!(self.events(), [Key(code, Pressed), Key(code, Released)]);
        assert!(self.im_requests.is_empty());
        assert_eq!(self.ime.uncertain_presses, 0);
    }

    fn gtk_echo(&mut self, text: &str, cause: ChangeCause) {
        use zwp_input_method_v2::Event::*;
        self.im_event(SurroundingText {
            text: text.into(),
            cursor: text.len() as u32,
            anchor: text.len() as u32,
        });
        self.im_event(TextChangeCause {
            cause: WEnum::Value(cause),
        });
        self.content_type(ContentPurpose::Normal, ContentHint::empty());
        self.im_event(Done);
    }
}

fn passthrough() -> serde_json::Value {
    serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
}

fn greeting() -> serde_json::Value {
    serde_json::json!({"expected_suffix": "nihao", "action": {
        "type": "commit", "mode_badge": "", "text": "你好", "delete_before_chars": 5
    }})
}

fn corrected_greeting(mut kb: Keyboard, short: bool) -> Keyboard {
    use ChangeCause::{InputMethod, Other};
    kb.ime.chromium_client = false;
    kb.gtk_echo("", InputMethod);
    let epoch = kb.ime.focus_epoch;
    let daemon = serve(&mut kb, 9, move |input| {
        let expected = if short {
            [
                Some(""),
                Some("n"),
                Some("ni"),
                None,
                None,
                Some("nih"),
                Some("niha"),
                Some("nihao"),
                Some("你好"),
            ]
        } else {
            [
                Some(""),
                Some("n"),
                Some("ni"),
                Some("nih"),
                Some("niha"),
                Some("nihap"),
                None,
                Some("nihao"),
                Some("你好"),
            ]
        };
        assert_eq!(input.focus_epoch, epoch);
        let backspace_seq = if short { 3 } else { 6 };
        if input.seq == backspace_seq {
            assert_eq!(input.key.keyval, keysym::BACKSPACE);
        }
        assert_eq!(
            input.evidence.confirmed_before.as_deref(),
            expected[input.seq as usize - 1]
        );
        assert!(!input.evidence.temporary_preedit);
        assert!(!input.evidence.completed_boundary);
        if input.seq == 9 {
            assert_eq!(input.receipts.len(), 1);
            assert_eq!(input.receipts[0].outcome, zeta_core::Outcome::Applied);
            assert_eq!(input.receipts[0].id.op_seq, 8);
        } else {
            assert!(input.receipts.is_empty());
        }
        if input.seq == 8 {
            assert_eq!(input.key.keyval, keysym::SPACE);
            greeting()
        } else {
            passthrough()
        }
    });
    let steps = if short {
        [
            (49, "n"),
            (23, "ni"),
            (BACKSPACE, "n"),
            (23, "ni"),
            (35, "nih"),
            (30, "niha"),
            (24, "nihao"),
        ]
    } else {
        [
            (49, "n"),
            (23, "ni"),
            (35, "nih"),
            (30, "niha"),
            (25, "nihap"),
            (BACKSPACE, "niha"),
            (24, "nihao"),
        ]
    };
    for (i, (code, text)) in steps.into_iter().enumerate() {
        kb.physical(code);
        kb.gtk_echo(
            text,
            if code == BACKSPACE {
                Other
            } else {
                InputMethod
            },
        );
        assert_eq!(kb.ime.focus_epoch, epoch, "epoch after step {}", i + 1);
        if code == BACKSPACE || (short && i == 3) {
            assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
        }
    }
    kb.queue_pair(SPACE);
    kb.ime.drain_keyboard(&kb.qh);
    assert!(kb.events().is_empty());
    assert_eq!(
        kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
        ["delete_surrounding_text", "commit_string", "commit"]
    );
    assert_eq!(kb.im_requests[0].1, pack(&[5, 0]));
    assert_eq!(&kb.im_requests[1].1[4..11], "你好\0".as_bytes());
    kb.im_requests.clear();
    kb.im_event(zwp_input_method_v2::Event::Done);
    kb.gtk_echo("", InputMethod);
    assert!(kb.ime.delivery.deadline().is_some());
    kb.gtk_echo("你好", InputMethod);
    kb.gtk_echo("你好", InputMethod);
    assert!(kb.ime.delivery.deadline().is_none());
    kb.physical(F);
    daemon.join().unwrap();
    kb
}

#[test]
fn delivery_same_target_no_echo_forwards_one_real_boundary_then_recovers() {
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    let daemon = serve(&mut kb, 6, |input| {
        assert_eq!(input.evidence.temporary_preedit, matches!(input.seq, 4 | 5));
        match input.seq {
            1 | 2 => passthrough(),
            3 => {
                assert!(input.evidence.confirmed_before.is_none());
                let mut reply = passthrough();
                reply["preserved_boundary"] = true.into();
                reply
            }
            4 => preview("n"),
            5 => serde_json::json!({"action": {
                "type":"commit", "mode_badge":"", "text":"你", "delete_before_chars":0
            }}),
            6 => {
                assert_eq!(input.receipts.len(), 1);
                assert_eq!(input.receipts[0].outcome, zeta_core::Outcome::Applied);
                assert_eq!(input.evidence.confirmed_before.as_deref(), Some("ni 你"));
                passthrough()
            }
            _ => unreachable!(),
        }
    });
    for code in [49, 23, SPACE] {
        kb.physical(code);
    }
    kb.echo("ni ", 3, 3);
    kb.queue_pair(49);
    kb.queue_pair(SPACE);
    kb.ime.drain_keyboard(&kb.qh);
    assert!(kb.events().is_empty());
    assert_eq!(
        kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
        [
            "set_preedit_string",
            "commit",
            "set_preedit_string",
            "commit_string",
            "commit"
        ]
    );
    kb.im_requests.clear();
    kb.echo("ni 你", 6, 6);
    kb.physical(F);
    daemon.join().unwrap();
}

#[test]
fn delivery_backspace_other_recovers_after_distinct_letter() {
    corrected_greeting(Keyboard::new(), false);
}

#[test]
fn delivery_backspace_retyped_letter_needs_distinct_echo() {
    corrected_greeting(Keyboard::new(), true);
}

#[test]
fn delivery_backspace_preserves_private_echo_guard() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.assert_direct(&[F, 23, 45, 20, 22, 19, 18, SPACE]);
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    assert_late_reveal_is_private(corrected_greeting(kb, false));
}

fn typed_ni(kb: &mut Keyboard, count: usize) -> std::thread::JoinHandle<()> {
    kb.ime.chromium_client = false;
    kb.gtk_echo("", ChangeCause::InputMethod);
    let daemon = serve(kb, count, |input| {
        assert!(input.receipts.is_empty());
        passthrough()
    });
    kb.physical(49);
    kb.gtk_echo("n", ChangeCause::InputMethod);
    kb.physical(23);
    kb.gtk_echo("ni", ChangeCause::InputMethod);
    daemon
}

#[test]
fn delivery_backspace_other_never_authorizes_boundary() {
    use zwp_input_method_v2::Event::*;
    for case in [
        "immediate",
        "bare done",
        "silent",
        "retyped",
        "lost transport",
    ] {
        let mut kb = Keyboard::new();
        let letter = matches!(case, "silent" | "retyped");
        let daemon = typed_ni(&mut kb, 3 + usize::from(letter));
        kb.physical(BACKSPACE);
        kb.gtk_echo("n", ChangeCause::Other);
        if letter {
            kb.physical(23);
            if case == "retyped" {
                kb.gtk_echo("ni", ChangeCause::InputMethod);
                kb.gtk_echo("ni", ChangeCause::InputMethod);
            }
        } else if case == "bare done" {
            kb.im_event(Done);
        }
        daemon.join().unwrap();
        if case == "lost transport" {
            kb.physical(35);
        }
        assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
        let epoch = kb.ime.focus_epoch;
        // An unverified boundary is sent locally. The next request tells
        // the daemon once that this word has already ended.
        let daemon = serve(&mut kb, 3, |input| {
            assert!(input.receipts.is_empty() || input.seq == 3);
            assert_eq!(input.evidence.completed_boundary, input.seq == 1);
            assert_eq!(input.evidence.temporary_preedit, input.seq < 3);
            match input.seq {
                1 => preview("f"),
                2 => serde_json::json!({"action": {
                    "type": "commit", "mode_badge": "", "text": "甲", "delete_before_chars": 0
                }}),
                _ => passthrough(),
            }
        });
        kb.physical(SPACE);
        assert!(case == "lost transport" || kb.ime.focus_epoch > epoch);
        let raw = match case {
            "lost transport" => "nh ",
            "silent" | "retyped" => "ni ",
            _ => "n ",
        };
        kb.gtk_echo(raw, ChangeCause::InputMethod);
        kb.queue_pair(F);
        kb.queue_pair(SPACE);
        kb.ime.drain_keyboard(&kb.qh);
        assert!(kb.events().is_empty());
        assert!(
            !kb.im_requests
                .iter()
                .any(|r| r.0 == "delete_surrounding_text")
        );
        kb.im_requests.clear();
        kb.gtk_echo(&format!("{raw}甲"), ChangeCause::InputMethod);
        kb.physical(F);
        daemon.join().unwrap();
    }
}

#[test]
fn delivery_backspace_other_rejects_selection_and_stale_echo() {
    use zwp_input_method_v2::Event::*;
    for case in [
        "old",
        "selection",
        "cursor",
        "suffix",
        "utf8",
        "accent",
        "zwj",
        "missing",
        "unknown",
        "no text",
        "two causes",
        "two snapshots",
        "not backspace",
        "twice",
    ] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, 3);
        let epoch = kb.ime.focus_epoch;
        kb.physical(if case == "not backspace" {
            F
        } else {
            BACKSPACE
        });
        daemon.join().unwrap();
        if case == "two snapshots" {
            kb.im_event(SurroundingText {
                text: "ni".into(),
                cursor: 2,
                anchor: 1,
            });
        }
        if case == "twice" {
            kb.gtk_echo("n", ChangeCause::Other);
        }
        if case == "two causes" {
            kb.im_event(TextChangeCause {
                cause: WEnum::Value(ChangeCause::InputMethod),
            });
        }
        if case != "missing" {
            kb.im_event(TextChangeCause {
                cause: if case == "unknown" {
                    WEnum::Unknown(999)
                } else {
                    WEnum::Value(ChangeCause::Other)
                },
            });
        }
        match case {
            "old" => kb.echo("ni", 2, 2),
            "selection" => kb.echo("n", 1, 0),
            "cursor" => kb.echo("n", 0, 0),
            "suffix" => kb.echo("nX", 1, 1),
            "utf8" => kb.echo("🙂", 1, 1),
            "accent" => kb.echo("n\u{301}", 1, 1),
            "zwj" => kb.echo("👩‍💻", 4, 4),
            "no text" => kb.im_event(Done),
            _ => kb.echo("n", 1, 1),
        }
        assert!(kb.ime.focus_epoch > epoch, "{case}");
        assert!(
            kb.ime.edit_evidence().request().confirmed_before.is_none(),
            "{case}"
        );
        assert!(kb.events().is_empty());
        assert!(kb.im_requests.is_empty());
    }
}

#[test]
fn delivery_backspace_requires_an_independent_explicit_letter_echo() {
    use zwp_input_method_v2::Event::*;
    for case in [
        "no letter",
        "unspecified",
        "unknown",
        "suffix",
        "selection",
        "old",
        "other",
    ] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, if case == "no letter" { 3 } else { 4 });
        kb.physical(BACKSPACE);
        kb.gtk_echo("n", ChangeCause::Other);
        let epoch = kb.ime.focus_epoch;
        if case != "no letter" {
            kb.physical(35);
        }
        daemon.join().unwrap();
        if case != "unspecified" {
            kb.im_event(TextChangeCause {
                cause: match case {
                    "unknown" => WEnum::Unknown(999),
                    "other" => WEnum::Value(ChangeCause::Other),
                    _ => WEnum::Value(ChangeCause::InputMethod),
                },
            });
        }
        match case {
            "no letter" => kb.echo("n", 1, 1),
            "suffix" => kb.echo("nhX", 2, 2),
            "selection" => kb.echo("nh", 2, 1),
            "old" => kb.echo("ni", 2, 2),
            _ => kb.echo("nh", 2, 2),
        }
        assert!(kb.ime.focus_epoch > epoch, "{case}");
        assert!(
            kb.ime.edit_evidence().request().confirmed_before.is_none(),
            "{case}"
        );
    }
}

#[test]
fn delivery_backspace_without_change_causes_keeps_normal_prediction_rules() {
    // Niri's text-input-v3 client may send only surrounding_text + done.
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    kb.echo("", 0, 0);
    let epoch = kb.ime.focus_epoch;
    let daemon = serve(&mut kb, 6, move |input| {
        assert_eq!(input.focus_epoch, epoch);
        let expected = ["", "n", "ni", "n", "ni", "nih"];
        assert_eq!(
            input.evidence.confirmed_before.as_deref(),
            Some(expected[input.seq as usize - 1])
        );
        passthrough()
    });
    for (code, text) in [
        (49, "n"),
        (23, "ni"),
        (BACKSPACE, "n"),
        (23, "ni"),
        (35, "nih"),
        (30, "niha"),
    ] {
        kb.physical(code);
        kb.echo(text, text.len() as u32, text.len() as u32);
    }
    daemon.join().unwrap();
}

#[test]
fn delivery_backspace_blocks_unconfirmed_updates_and_voice() {
    let mut kb = Keyboard::new();
    let daemon = typed_ni(&mut kb, 3);
    kb.physical(BACKSPACE);
    daemon.join().unwrap();
    kb.gtk_echo("n", ChangeCause::Other);
    kb.ime.handle_push_response(
        DaemonResponse::AsyncUpdate {
            revision: kb.ime.last_revision,
            preedit: "late".into(),
            candidates: vec![],
            selected_index: 0,
            mode_badge: String::new(),
        },
        &kb.qh,
    );
    kb.ime.voice.reset(Phase::Confirm("test".into()));
    kb.ime.prepare_voice_popup();
    assert!(kb.events().is_empty());
    assert!(kb.im_requests.is_empty());
    kb.ime.commit_voice("test");
    assert!(matches!(kb.ime.voice.phase, Phase::Confirm(_)));
    assert!(kb.ime.preedit_text.is_empty());
    assert!(kb.events().is_empty());
    assert!(kb.im_requests.is_empty());
}

#[test]
fn delivery_backspace_expiry_before_ipc_keeps_the_word_local() {
    let mut kb = Keyboard::new();
    let daemon = typed_ni(&mut kb, 3);
    kb.physical(BACKSPACE);
    kb.gtk_echo("n", ChangeCause::Other);
    daemon.join().unwrap();
    let epoch = kb.ime.focus_epoch;
    std::thread::sleep(Duration::from_millis(250));
    kb.assert_direct(&[35]);
    assert!(kb.ime.focus_epoch > epoch);
    kb.gtk_echo("nh", ChangeCause::InputMethod);
    kb.assert_direct(&[SPACE]);
    let request = kb.ime.edit_evidence().request();
    assert!(request.completed_boundary && request.temporary_preedit);
}

#[test]
fn delivery_backspace_rechecks_expiry_during_ipc() {
    let mut kb = Keyboard::new();
    let daemon = typed_ni(&mut kb, 5);
    kb.physical(BACKSPACE);
    kb.gtk_echo("n", ChangeCause::Other);
    kb.physical(23);
    kb.gtk_echo("ni", ChangeCause::InputMethod);
    let epoch = kb.ime.focus_epoch;

    // Delay the compositor sync after the valid daemon reply. This crosses
    // the prediction deadline without triggering a socket read timeout.
    let compositor = kb.compositor(|socket| {
        std::thread::sleep(Duration::from_millis(250));
        answer_sync(socket, vec![]);
    });
    kb.ime.im_queue = kb.queue.take();
    kb.key(35, Pressed);
    kb.queue = kb.ime.im_queue.take();
    kb.key(35, Released);
    compositor.join().unwrap();
    daemon.join().unwrap();
    assert_eq!(kb.events(), [Key(35, Pressed), Key(35, Released)]);
    assert!(kb.ime.focus_epoch > epoch);
    kb.gtk_echo("nih", ChangeCause::InputMethod);
    kb.physical(SPACE);
    let request = kb.ime.edit_evidence().request();
    assert!(request.completed_boundary && request.temporary_preedit);
}

#[test]
fn delivery_backspace_rechecks_focus_and_inflight_replies() {
    use zwp_input_method_v2::Event::*;
    for after_other in [false, true] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, 3);
        kb.physical(BACKSPACE);
        daemon.join().unwrap();
        if after_other {
            kb.gtk_echo("n", ChangeCause::Other);
        }
        kb.queue_pair(23);
        kb.im_event(Deactivate);
        kb.im_event(Activate);
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        kb.echo("B", 1, 1);
        kb.ime.drain_keyboard(&kb.qh);
        assert!(kb.events().is_empty());
        assert!(kb.im_requests.is_empty());
        assert_eq!(kb.ime.uncertain_presses, 1);
        assert_eq!(
            kb.ime.edit_evidence().request().confirmed_before.as_deref(),
            Some("B")
        );
    }
    for change in ["selection", "type", "focus"] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, 4);
        kb.physical(BACKSPACE);
        kb.gtk_echo("n", ChangeCause::Other);
        kb.physical(35);
        kb.gtk_echo("nh", ChangeCause::InputMethod);
        daemon.join().unwrap();
        let daemon = serve(&mut kb, 1, |input| {
            assert_eq!(input.evidence.confirmed_before.as_deref(), Some("nh"));
            serde_json::json!({"expected_suffix": "nh", "action": {
                "type": "commit", "mode_badge": "", "text": "你好", "delete_before_chars": 2
            }})
        });
        if change == "selection" {
            kb.change_during_reply(SPACE, "nh", 2, 1);
        } else {
            let id = kb.ime.im.as_ref().unwrap().id().protocol_id();
            let event = |name| pack(&[id, (8 << 16) | im_event_code(name)]);
            let private = pack(&[
                id,
                (16 << 16) | im_event_code("content_type"),
                0,
                ContentPurpose::Password as u32,
            ]);
            // The first synchronized Done blocks on FocusIn. Its own sync
            // must still catch the queued target change before forwarding.
            let mut batches = vec![[private, event("done")].concat()];
            if change == "focus" {
                batches.push([event("deactivate"), event("done")].concat());
            }
            batches.push(vec![]);
            let compositor = kb.sync_batches(batches);
            kb.ime.im_queue = kb.queue.take();
            kb.key(SPACE, Pressed);
            kb.key(SPACE, Released);
            compositor.join().unwrap();
        }
        daemon.join().unwrap();
        let expected = if change == "focus" {
            vec![]
        } else {
            vec![Key(SPACE, Pressed), Key(SPACE, Released)]
        };
        assert_eq!(kb.events(), expected);
        assert!(kb.im_requests.is_empty());
        assert_eq!(kb.ime.uncertain_presses, u64::from(change == "focus"));
    }
}

#[test]
fn delivery_backspace_rejects_edits_before_its_followup_letter_is_forwarded() {
    for commit in [false, true] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, 3);
        kb.physical(BACKSPACE);
        kb.gtk_echo("n", ChangeCause::Other);
        daemon.join().unwrap();
        let daemon = serve(&mut kb, 2, move |input| {
            if input.seq == 1 {
                assert_eq!(input.key.as_ascii_char(), Some('h'));
                assert!(input.evidence.confirmed_before.is_none());
                if commit {
                    return serde_json::json!({"action": {
                        "type": "commit", "mode_badge": "", "text": "甲", "delete_before_chars": 0
                    }});
                }
                return preview("h");
            }
            assert!(input.evidence.completed_boundary);
            assert!(input.evidence.temporary_preedit);
            assert_eq!(input.receipts.len(), usize::from(commit));
            if commit {
                assert_eq!(input.receipts[0].outcome, zeta_core::Outcome::Rejected);
            }
            passthrough()
        });
        kb.physical(35);
        kb.gtk_echo("nh", ChangeCause::InputMethod);
        kb.physical(SPACE);
        kb.physical(F);
        daemon.join().unwrap();
    }
}

#[test]
fn delivery_backspace_drops_recovery_on_reclassification() {
    use zwp_input_method_v2::Event::*;
    for purpose in [
        ContentPurpose::Password,
        ContentPurpose::Terminal,
        ContentPurpose::Alpha,
    ] {
        let mut kb = Keyboard::new();
        let daemon = typed_ni(&mut kb, 3);
        kb.physical(BACKSPACE);
        kb.gtk_echo("n", ChangeCause::Other);
        daemon.join().unwrap();
        let epoch = kb.ime.focus_epoch;
        kb.content_type(purpose, ContentHint::empty());
        kb.im_event(Done);
        assert!(kb.ime.focus_epoch > epoch);
        assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
        if purpose != ContentPurpose::Alpha {
            kb.assert_direct(&[23, 35, SPACE]);
        }
    }
}

#[test]
fn delivery_other_change_revokes_an_identical_gtk_snapshot() {
    use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ChangeCause;
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    kb.echo("LRni", 4, 4);
    let epoch = kb.ime.focus_epoch;
    kb.im_event(TextChangeCause {
        cause: WEnum::Value(ChangeCause::Other),
    });
    kb.echo("LRni", 4, 4);
    assert!(kb.ime.focus_epoch > epoch);
    assert!(
        kb.ime
            .delivery
            .evidence(false)
            .request()
            .confirmed_before
            .is_none()
    );
    kb.echo("LRni", 2, 2);
    assert_eq!(
        kb.ime
            .delivery
            .evidence(false)
            .request()
            .confirmed_before
            .as_deref(),
        Some("LR")
    );
}

#[test]
fn delivery_invalid_start_bypasses_preedit_through_the_boundary() {
    for (text, cursor, anchor) in [("ab", 1, 2), ("🙂", 2, 2), ("e\u{301}", 1, 1)] {
        let mut kb = Keyboard::new();
        kb.echo(text, cursor, anchor);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        kb.ime.client = DaemonClient::new(path);
        for code in [F, 34, 57] {
            kb.key(code, Pressed);
            kb.key(code, Released);
            assert_eq!(kb.events(), [Key(code, Pressed), Key(code, Released)]);
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(kb.im_requests.is_empty());
        assert_eq!(kb.ime.uncertain_presses, 0);
    }
}

fn preview(text: &str) -> serde_json::Value {
    serde_json::json!({"action": {
        "type":"update_preedit", "revision":1, "preedit":text, "cursor":text.len(),
        "mode_badge":"", "candidates":[], "selected_index":0
    }})
}

#[test]
fn delivery_delayed_preedit_preserves_key_after_same_field_cursor_move() {
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    kb.echo("ab", 2, 2);
    let daemon = serve(&mut kb, 1, |_| preview("f"));
    kb.change_during_reply(F, "ab", 1, 1);
    daemon.join().unwrap();
    assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
    assert!(kb.im_requests.is_empty());
    assert!(!kb.ime.has_active_preedit);
    assert_eq!(kb.ime.uncertain_presses, 0);
    kb.key(34, Pressed);
    kb.key(34, Released);
    assert_eq!(kb.events(), [Key(34, Pressed), Key(34, Released)]);
    assert!(kb.im_requests.is_empty());
}

#[test]
fn delivery_rejected_preedit_keeps_raw_and_boundary_before_next_character() {
    for (text, cursor, anchor) in [("ab", 1, 2), ("🙂", 2, 2)] {
        let mut kb = Keyboard::new();
        kb.ime.chromium_client = false;
        kb.echo("ab", 2, 2);
        kb.ime.queue_preedit("ni", 2);
        assert!(kb.events().is_empty());
        kb.im_requests.clear();
        let daemon = serve(&mut kb, 2, |input| {
            if input.seq == 1 {
                assert_eq!(input.key.keyval, keysym::SPACE);
                serde_json::json!({"action": {
                    "type":"commit", "mode_badge":"", "text":"你", "delete_before_chars":0
                }})
            } else {
                assert!(input.evidence.temporary_preedit);
                assert_eq!(input.receipts.len(), 1);
                assert_eq!(input.receipts[0].outcome, zeta_core::Outcome::Rejected);
                preview("f")
            }
        });
        kb.change_during_reply(57, text, cursor, anchor);
        assert_eq!(kb.events(), [Key(57, Pressed), Key(57, Released)]);
        assert!(!kb.ime.has_active_preedit);
        assert_eq!(kb.ime.uncertain_presses, 0);
        kb.echo("ni ", 3, 3);
        kb.key(F, Pressed);
        kb.key(F, Released);
        daemon.join().unwrap();
        assert!(kb.events().is_empty());
        assert_eq!(
            kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
            [
                "set_preedit_string",
                "commit_string",
                "commit",
                "set_preedit_string",
                "commit"
            ]
        );
        assert_eq!(&kb.im_requests[1].1[4..7], b"ni\0");
        assert_eq!(kb.ime.preedit_text, "f");
    }
}

#[test]
fn delivery_transport_loss_flushes_preedit_and_invalidates_the_daemon_composition() {
    let mut kb = Keyboard::new();
    kb.ime.has_active_preedit = true;
    kb.ime.preedit_text = "ni".into();
    let original = kb.ime.focus_epoch;
    for code in [F, 57] {
        kb.key(code, Pressed);
        kb.key(code, Released);
        assert_eq!(kb.events(), [Key(code, Pressed), Key(code, Released)]);
    }
    assert_eq!(kb.im_requests[1].0, "commit_string");
    assert_eq!(&kb.im_requests[1].1[4..7], b"ni\0");
    assert_eq!(kb.im_requests.len(), 3);
    assert!(!kb.ime.bypass_word);
    assert!(kb.ime.focus_epoch > original);
}

#[test]
fn delivery_wire_order_binds_a_queued_press_to_its_original_field() {
    let mut kb = Keyboard::new();
    kb.queue_pair(F);
    kb.im_event(zwp_input_method_v2::Event::Deactivate);
    kb.im_event(zwp_input_method_v2::Event::Activate);
    kb.im_event(zwp_input_method_v2::Event::Done);
    kb.ime.drain_keyboard(&kb.qh);
    assert!(kb.events().is_empty());
    assert!(kb.ime.grabbed_keys.is_empty());
    assert!(kb.ime.active_repeat.is_none());
    assert_eq!(kb.ime.uncertain_presses, 1);
}

#[test]
fn delivery_ambiguous_focus_during_daemon_roundtrip_withholds_press_and_release() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    let original = kb.ime.target_epoch;
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    kb.im_event(SurroundingText {
        text: "B|".into(),
        cursor: 2,
        anchor: 2,
    });
    kb.im_event(Done);
    assert_ne!(original, kb.ime.target_epoch);
    // A lost IPC reply and an ordinary pass-through must both stop here.
    for key in [57, F] {
        assert!(!kb.ime.check_target(original, 1, key, None));
        kb.key(key, Released);
        assert!(kb.events().is_empty());
    }
    assert!(kb.im_requests.is_empty());
    assert_eq!(kb.ime.uncertain_presses, 2);
    assert_eq!(
        kb.ime
            .delivery
            .evidence(false)
            .request()
            .confirmed_before
            .as_deref(),
        Some("B|")
    );
    assert!(!kb.ime.delivery.evidence(false).request().temporary_preedit);
}

#[test]
fn delivery_unclassified_activation_forwards_without_key_ipc() {
    use zwp_input_method_v2::Event::*;
    for echo in [None, Some(""), Some("fixture")] {
        let mut kb = Keyboard::new();
        kb.echo("previous", 8, 8);
        kb.im_event(Activate);
        if let Some(text) = echo {
            kb.echo(text, text.len() as u32, text.len() as u32);
        } else {
            kb.im_event(Done);
        }
        assert!(kb.events().is_empty());
        assert!(kb.im_requests.iter().all(|r| r.0 == "commit"));
        kb.im_requests.clear();
        kb.assert_direct(&[49, 23, 35, 30, 24, 57]);
        kb.echo("fixture", 7, 7);
        assert!(kb.ime.pending.surrounding_text.is_empty());
        assert!(!kb.ime.pending.has_surrounding);
        assert!(
            kb.ime
                .delivery
                .evidence(false)
                .request()
                .confirmed_before
                .is_none()
        );
    }
}

#[test]
fn delivery_classification_is_double_buffered() {
    use zwp_input_method_v2::Event::*;
    for (purpose, hint) in [
        (WEnum::Unknown(99), WEnum::Value(ContentHint::empty())),
        (
            WEnum::Value(ContentPurpose::Normal),
            WEnum::Unknown(1 << 30),
        ),
        (
            WEnum::Value(ContentPurpose::Normal),
            WEnum::Value(ContentHint::HiddenText),
        ),
        (
            WEnum::Value(ContentPurpose::Terminal),
            WEnum::Value(ContentHint::SensitiveData),
        ),
        (
            WEnum::Value(ContentPurpose::Pin),
            WEnum::Value(ContentHint::empty()),
        ),
        (
            WEnum::Value(ContentPurpose::Password),
            WEnum::Value(ContentHint::empty()),
        ),
        (
            WEnum::Value(ContentPurpose::Email),
            WEnum::Value(ContentHint::empty()),
        ),
        (
            WEnum::Value(ContentPurpose::Url),
            WEnum::Value(ContentHint::empty()),
        ),
    ] {
        let mut kb = Keyboard::new();
        kb.im_event(Activate);
        kb.im_event(SurroundingText {
            text: "fixture".into(),
            cursor: 7,
            anchor: 7,
        });
        kb.im_event(ContentType { purpose, hint });
        kb.im_event(Done);
        kb.im_event(Done);
        assert!(kb.ime.pending.surrounding_text.is_empty());
        kb.assert_direct(&[F, 57]);
    }
    for before in [Some("GTK"), None] {
        let mut kb = Keyboard::new();
        kb.im_event(Activate);
        if let Some(text) = before {
            kb.im_event(SurroundingText {
                text: text.into(),
                cursor: 3,
                anchor: 3,
            });
        }
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        kb.im_event(Done);
        kb.im_event(Done);
        let daemon = serve(&mut kb, 1, move |input| {
            assert!(!input.evidence.temporary_preedit);
            assert_eq!(input.evidence.confirmed_before.as_deref(), before);
            serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
        });
        kb.queue_pair(F);
        kb.ime.drain_keyboard(&kb.qh);
        daemon.join().unwrap();
        assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
        assert!(kb.im_requests.is_empty());
    }
}

#[test]
fn delivery_terminal_purpose_keeps_echo_and_noecho_local() {
    use zwp_input_method_v2::Event::*;
    for echo in [false, true] {
        let mut kb = Keyboard::new();
        kb.im_event(Activate);
        kb.content_type(ContentPurpose::Terminal, ContentHint::empty());
        kb.im_event(Done);
        if echo {
            kb.echo("prompt", 6, 6);
        }
        kb.assert_direct(&[49, 23, 35, 30, 24, 57]);
        assert!(kb.ime.pending.surrounding_text.is_empty());
        assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());

        // An explicit normal field in a new activation still gets full input.
        kb.im_event(Activate);
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        kb.echo("", 0, 0);
        let daemon = serve(&mut kb, 1, |input| {
            assert_eq!(input.evidence.confirmed_before.as_deref(), Some(""));
            assert!(!input.evidence.temporary_preedit);
            preview("f")
        });
        kb.queue_pair(F);
        kb.ime.drain_keyboard(&kb.qh);
        daemon.join().unwrap();
        assert_eq!(kb.ime.preedit_text, "f");
    }
}

#[test]
fn delivery_activation_requests_type_once() {
    use zwp_input_method_v2::Event::*;
    for purpose in [ContentPurpose::Normal, ContentPurpose::Password] {
        let mut kb = Keyboard::new();
        kb.im_event(Activate);
        kb.im_event(Done);
        kb.im_event(Done);
        assert!(kb.events().is_empty());
        assert_eq!(kb.im_requests, [("commit", 1u32.to_ne_bytes().to_vec())]);
        kb.im_requests.clear();
        kb.content_type(purpose, ContentHint::empty());
        kb.im_event(Done);
        if purpose == ContentPurpose::Password {
            kb.assert_direct(&[F]);
        } else {
            // The tracker may still be catching up with the new window.
            assert!(!kb.ime.chromium_client);
            let daemon = serve(&mut kb, 1, |input| {
                assert!(input.evidence.temporary_preedit);
                preview("f")
            });
            kb.queue_pair(F);
            kb.ime.drain_keyboard(&kb.qh);
            daemon.join().unwrap();
            assert!(kb.events().is_empty());
            assert_eq!(kb.ime.preedit_text, "f");
            assert_eq!(
                kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
                ["set_preedit_string", "commit"]
            );
        }
    }
}

#[test]
fn delivery_late_type_cannot_upgrade_captured_keys() {
    use zwp_input_method_v2::Event::*;
    for (private, queued) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut kb = Keyboard::new();
        kb.im_event(Activate);
        if private {
            kb.content_type(ContentPurpose::Password, ContentHint::empty());
        }
        kb.im_event(Done);
        assert!(kb.events().is_empty());
        kb.im_requests.clear();
        if !queued {
            kb.assert_direct(&[49]);
        }
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        if queued {
            // Ordinary type is only pending. Dispatch follows the Done.
            kb.queue_pair(49);
        }
        kb.im_event(Done);
        if queued {
            kb.ime.drain_keyboard(&kb.qh);
            assert_eq!(kb.events(), [Key(49, Pressed), Key(49, Released)]);
        }
        kb.assert_direct(&[23, 57]);
        kb.echo("fixture", 7, 7);
        let daemon = serve(&mut kb, 1, |input| {
            assert!(input.evidence.confirmed_before.is_none());
            assert!(input.evidence.temporary_preedit);
            preview("f")
        });
        kb.queue_pair(F);
        kb.ime.drain_keyboard(&kb.qh);
        daemon.join().unwrap();
        assert!(kb.events().is_empty());
        assert_eq!(kb.ime.preedit_text, "f");
    }
}

#[test]
fn delivery_revealing_password_across_reactivation_keeps_echo_private() {
    use zwp_input_method_v2::Event::*;
    for first_echo in [None, Some(""), Some("fixture")] {
        let mut kb = Keyboard::new();
        kb.content_type(ContentPurpose::Password, ContentHint::empty());
        kb.im_event(Done);
        kb.assert_direct(&[49]); // n
        // Toggling visibility may reactivate the same input element.
        kb.im_event(Deactivate);
        kb.im_event(Done);
        kb.im_event(Activate);
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        if let Some(text) = first_echo {
            let end = text.len() as u32;
            kb.echo(text, end, end);
        } else {
            kb.im_event(Done);
        }
        kb.assert_direct(&[23, 35]); // ih after revealing
        kb.echo("fixture", 7, 7);
        kb.assert_direct(&[30, 24, 57]); // ao and one literal boundary
        assert!(!kb.ime.bypass_word);
        let daemon = serve(&mut kb, 1, |input| {
            assert!(input.evidence.confirmed_before.is_none());
            assert!(input.evidence.temporary_preedit);
            preview("f")
        });
        kb.queue_pair(F);
        kb.ime.drain_keyboard(&kb.qh);
        daemon.join().unwrap();
        assert!(kb.ime.pending.surrounding_text.is_empty());
        assert!(kb.events().is_empty());
        assert_eq!(kb.ime.preedit_text, "f");
    }
}

#[test]
fn delivery_unclassified_or_terminal_word_stays_local_through_reactivation() {
    use zwp_input_method_v2::Event::*;
    for field in [
        None,
        Some(ContentPurpose::Terminal),
        Some(ContentPurpose::Password),
    ] {
        for separate_batch in [true, false] {
            let mut kb = Keyboard::new();
            kb.im_event(Activate);
            if let Some(purpose) = field {
                kb.content_type(purpose, ContentHint::empty());
            }
            kb.im_event(Done);
            kb.events();
            kb.im_requests.clear();
            kb.assert_direct(&[49]);
            kb.im_event(Deactivate);
            if separate_batch {
                kb.im_event(Done);
            }
            kb.im_event(Activate);
            kb.content_type(ContentPurpose::Normal, ContentHint::empty());
            kb.echo("", 0, 0);
            kb.assert_direct(&[23, 35, 30, 24, 57]);
            assert!(!kb.ime.bypass_word);
            assert!(kb.ime.edit_evidence().request().temporary_preedit);
        }
    }
}

#[test]
fn delivery_ambiguous_queued_or_inflight_press_withholds_suffix_through_real_boundary() {
    use zwp_input_method_v2::Event::*;
    for queued in [false, true] {
        for key in [57, 35] {
            let mut kb = Keyboard::new();
            let original = kb.ime.target_epoch;
            kb.echo("ni", 2, 2);
            if queued {
                kb.queue_pair(key);
            }
            kb.im_event(Deactivate);
            kb.im_event(Done);
            kb.im_event(Activate);
            kb.content_type(ContentPurpose::Normal, ContentHint::empty());
            // The identical echo cannot establish the identity of a widget.
            kb.echo("ni", 2, 2);
            if queued {
                kb.ime.drain_keyboard(&kb.qh);
            } else {
                assert!(!kb.ime.check_target(original, 1, key, None));
                kb.key(key, Released);
            }
            assert!(kb.events().is_empty());
            assert!(kb.im_requests.is_empty());
            assert!(kb.ime.grabbed_keys.is_empty());
            assert_eq!(kb.ime.uncertain_presses, 1);
            assert!(kb.ime.bypass_word);
            kb.assert_direct(&[30, 24, 57]);
            assert!(!kb.ime.bypass_word);
            assert!(kb.ime.edit_evidence().request().temporary_preedit);
        }
    }
}

#[test]
fn delivery_empty_ordinary_activation_after_password_can_verify_new_stream() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    kb.echo("", 0, 0);
    let daemon = serve(&mut kb, 2, |input| {
        let before = if input.seq == 1 { "" } else { "f" };
        assert_eq!(input.evidence.confirmed_before.as_deref(), Some(before));
        assert!(!input.evidence.temporary_preedit);
        serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
    });
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    kb.echo("f", 1, 1);
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    assert_eq!(
        kb.events(),
        [
            Key(F, Pressed),
            Key(F, Released),
            Key(F, Pressed),
            Key(F, Released)
        ]
    );
}

fn matched_letter_after_password() -> Keyboard {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.assert_direct(&[F, 23, 45, 20, 22, 19, 18, 57]); // private fixture and boundary
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    kb.echo("", 0, 0);
    let daemon = serve(&mut kb, 1, |input| {
        assert_eq!(input.evidence.confirmed_before.as_deref(), Some(""));
        serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
    });
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
    kb.ime.client = DaemonClient::new(PathBuf::new());
    kb.echo("f", 1, 1);
    let evidence = kb.ime.edit_evidence().request();
    assert_eq!(evidence.confirmed_before.as_deref(), Some("f"));
    assert!(!evidence.temporary_preedit);
    kb
}

fn assert_late_reveal_is_private(mut kb: Keyboard) {
    kb.echo("fixture", 7, 7);
    let daemon = serve(&mut kb, 1, |input| {
        assert!(input.evidence.confirmed_before.is_none());
        assert!(input.evidence.temporary_preedit);
        preview("f")
    });
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    assert!(kb.ime.pending.surrounding_text.is_empty());
    assert!(kb.events().is_empty());
    assert_eq!(kb.ime.preedit_text, "f");
}

#[test]
fn delivery_late_reveal_after_matching_prediction_avoids_private_context() {
    assert_late_reveal_is_private(matched_letter_after_password());
}

#[test]
fn delivery_late_reveal_after_matching_prediction_in_different_field() {
    use zwp_input_method_v2::Event::*;
    let mut kb = matched_letter_after_password();
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    assert_late_reveal_is_private(kb);
}

#[test]
fn delivery_guard_can_predict_after_gtk_repeats_an_external_empty_echo() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    // GTK sends Other on activation, then repeats it in a separate batch.
    for _ in 0..2 {
        kb.im_event(TextChangeCause {
            cause: WEnum::Value(ChangeCause::Other),
        });
        kb.echo("", 0, 0);
    }
    let daemon = serve(&mut kb, 1, |input| {
        assert!(input.evidence.confirmed_before.is_none());
        assert!(!input.evidence.temporary_preedit);
        serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
    });
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
    assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
    kb.echo("f", 1, 1);
    let evidence = kb.ime.edit_evidence().request();
    assert_eq!(evidence.confirmed_before.as_deref(), Some("f"));
    assert!(!evidence.temporary_preedit);
    assert_late_reveal_is_private(kb);
}

#[test]
fn delivery_guard_preserves_known_stream_echoes_across_a_commit() {
    let mut kb = matched_letter_after_password();
    let daemon = serve(&mut kb, 3, |input| {
        let expected = ["f", "ff", "f甲"][input.seq as usize - 1];
        assert_eq!(input.evidence.confirmed_before.as_deref(), Some(expected));
        assert!(!input.evidence.temporary_preedit);
        if input.seq == 2 {
            serde_json::json!({"expected_suffix": "f", "action": {
                "type": "commit", "mode_badge": "", "text": "甲", "delete_before_chars": 1
            }})
        } else {
            serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
        }
    });
    kb.echo("f", 1, 1); // Duplicate of the last confirmed report.
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    kb.echo("ff", 2, 2);
    kb.queue_pair(57);
    kb.ime.drain_keyboard(&kb.qh);
    kb.echo("ff", 2, 2);
    kb.echo("f", 1, 1); // GTK can first report the intermediate deletion.
    assert!(kb.ime.delivery.deadline().is_some());
    kb.echo("f甲", 4, 4);
    assert!(kb.ime.delivery.deadline().is_none());
    kb.echo("f甲", 4, 4);
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    assert_eq!(
        kb.events(),
        [
            Key(F, Pressed),
            Key(F, Released),
            Key(F, Pressed),
            Key(F, Released)
        ]
    );
    assert_eq!(
        kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
        ["delete_surrounding_text", "commit_string", "commit"]
    );
    kb.echo("f甲f", 5, 5);
    assert_late_reveal_is_private(kb);
}

#[test]
fn delivery_external_echo_cannot_clear_guard_after_empty_activation() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    kb.echo("", 0, 0);
    let daemon = serve(
        &mut kb,
        1,
        |_| serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}}),
    );
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
    daemon.join().unwrap();
    kb.im_event(TextChangeCause {
        cause: WEnum::Value(ChangeCause::Other),
    });
    kb.echo("f", 1, 1);
    kb.echo("fixture", 7, 7);
    assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
    assert!(kb.ime.pending.surrounding_text.is_empty());
}

#[test]
fn delivery_literal_drained_before_done_survives_same_target_type_changes() {
    use zwp_input_method_v2::Event::*;
    for separate_batch in [true, false] {
        let mut kb = Keyboard::new();
        kb.content_type(ContentPurpose::Password, ContentHint::empty());
        kb.assert_direct(&[49]); // Drain 'n' while Password is still pending.
        if separate_batch {
            kb.im_event(Done);
        }
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        kb.im_event(Done);
        kb.assert_direct(&[23, 35, 30, 24, 57]); // ihao and the boundary
        let daemon = serve(&mut kb, 1, |input| {
            assert!(input.evidence.confirmed_before.is_none());
            preview("f")
        });
        kb.queue_pair(F);
        kb.ime.drain_keyboard(&kb.qh);
        daemon.join().unwrap();
        assert_eq!(kb.ime.preedit_text, "f");
    }
}

#[test]
fn delivery_consumed_voice_shortcut_keeps_release_across_deactivation() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    let tmp = tempfile::tempdir().unwrap();
    kb.ime.voice_socket = tmp.path().join("voice.sock");
    let _voice = UnixListener::bind(&kb.ime.voice_socket).unwrap();
    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
    kb.queue_key(66, Pressed);
    kb.ime.drain_keyboard(&kb.qh);
    assert!(matches!(kb.ime.voice.phase, Phase::Recording));
    assert!(kb.events().is_empty());
    kb.im_requests.clear();
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    assert!(matches!(kb.ime.voice.phase, Phase::Idle));
    kb.queue_key(66, Released);
    kb.ime.drain_keyboard(&kb.qh);
    assert!(kb.events().is_empty());
    kb.assert_direct(&[66]);
}

#[test]
fn delivery_voice_alt_replayed_for_private_chord_forwards_its_release() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "LeftAlt".to_owned().try_into().unwrap();
    kb.key(LEFT_ALT, Pressed);
    kb.im_event(Deactivate);
    kb.im_event(Done);
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Password, ContentHint::empty());
    kb.im_event(Done);
    kb.queue_pair(F);
    kb.ime.drain_keyboard(&kb.qh);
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
}

#[test]
fn delivery_key_before_activation_done_stays_out_of_later_evidence() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.im_event(Activate);
    kb.content_type(ContentPurpose::Normal, ContentHint::empty());
    kb.queue_pair(49);
    kb.im_event(Done);
    kb.ime.drain_keyboard(&kb.qh);
    assert_eq!(kb.events(), [Key(49, Pressed), Key(49, Released)]);
    kb.echo("fixture", 7, 7);
    assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
    assert!(kb.ime.pending.surrounding_text.is_empty());
}

#[test]
fn delivery_redacted_context_preserves_selection_safety_and_revokes_old_echo() {
    use zwp_input_method_v2::Event::*;
    for private in [true, false] {
        let mut kb = Keyboard::new();
        kb.echo("previous", 8, 8);
        if !private {
            kb.im_event(Activate);
        }
        kb.im_event(SurroundingText {
            text: "fixture".into(),
            cursor: 7,
            anchor: 3,
        });
        if private {
            // Two updates can arrive before the compositor's next Done.
            kb.content_type(ContentPurpose::Password, ContentHint::empty());
        } else {
            kb.im_event(Done);
        }
        kb.content_type(ContentPurpose::Normal, ContentHint::empty());
        kb.im_event(Done);
        assert!(kb.ime.edit_evidence().request().confirmed_before.is_none());
        assert!(kb.ime.pending.unsafe_cursor());
        assert!(kb.events().is_empty());
        kb.im_requests.clear();
        kb.assert_direct(&[F, 57]);
        kb.echo("fixture", 3, 3);
        assert!(!kb.ime.pending.unsafe_cursor());
        assert!(kb.ime.pending.surrounding_text.is_empty());
    }
}

#[test]
fn delivery_unclassified_blocks_voice_and_updates() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "F8".to_owned().try_into().unwrap();
    kb.ime.voice.reset(Phase::Confirm("fixture".into()));
    kb.im_event(Activate);
    kb.im_event(Done);
    assert!(matches!(kb.ime.voice.phase, Phase::Idle));
    assert!(kb.events().is_empty());
    kb.im_requests.clear();
    kb.assert_direct(&[66, LEFT_ALT, ENTER]);
    kb.ime.voice.start_at = Some(Instant::now());
    kb.ime.voice_timer(Instant::now(), &kb.qh);
    assert!(matches!(kb.ime.voice.phase, Phase::Idle));
    kb.ime.handle_push_response(
        DaemonResponse::AsyncUpdate {
            revision: kb.ime.last_revision,
            preedit: "late".into(),
            candidates: vec![],
            selected_index: 0,
            mode_badge: String::new(),
        },
        &kb.qh,
    );
    assert!(kb.events().is_empty());
    assert!(kb.im_requests.is_empty());
    assert!(kb.ime.preedit_text.is_empty());
}

#[test]
fn delivery_password_discards_context_and_never_sends_a_key() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.im_event(SurroundingText {
        text: "public".into(),
        cursor: 6,
        anchor: 6,
    });
    kb.im_event(Done);
    kb.im_event(ContentType {
        hint: WEnum::Value(ContentHint::SensitiveData),
        purpose: WEnum::Value(ContentPurpose::Normal),
    });
    kb.im_event(SurroundingText {
        text: "private".into(),
        cursor: 7,
        anchor: 7,
    });
    kb.im_event(Done);
    assert_eq!(kb.ime.field, Field::Private);
    assert!(kb.ime.pending.surrounding_text.is_empty());
    assert!(
        kb.ime
            .delivery
            .evidence(false)
            .request()
            .confirmed_before
            .is_none()
    );

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    kb.ime.client = DaemonClient::new(path);
    kb.key(F, Pressed);
    kb.key(F, Released);
    assert_eq!(kb.events(), [Key(F, Pressed), Key(F, Released)]);
    assert!(kb.im_requests.is_empty());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn delivery_unverified_boundary_is_forwarded_once_without_a_delete() {
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    let daemon = serve(&mut kb, 2, |input| {
        if input.seq == 1 {
            assert_eq!(input.key.keyval, keysym::SPACE);
            assert!(input.evidence.confirmed_before.is_none());
            serde_json::json!({"expected_suffix": "nihao", "action": {
                "type": "commit", "mode_badge": "", "text": "你好", "delete_before_chars": 5
            }})
        } else {
            assert!(input.evidence.temporary_preedit);
            assert_eq!(input.receipts.len(), 1);
            assert_eq!(input.receipts[0].outcome, zeta_core::Outcome::Rejected);
            serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
        }
    });
    for code in [57, F] {
        kb.key(code, Pressed);
        kb.key(code, Released);
        assert_eq!(kb.events(), [Key(code, Pressed), Key(code, Released)]);
        assert!(kb.im_requests.is_empty());
    }
    daemon.join().unwrap();
}

#[test]
fn delivery_sends_delete_commit_and_next_preedit_in_one_transaction() {
    use zwp_input_method_v2::Event::*;
    let mut kb = Keyboard::new();
    kb.ime.chromium_client = false;
    kb.im_event(SurroundingText {
        text: "你好".into(),
        cursor: 6,
        anchor: 6,
    });
    kb.im_event(Done);
    let daemon = serve(&mut kb, 1, |input| {
        assert_eq!(input.evidence.confirmed_before.as_deref(), Some("你好"));
        serde_json::json!({"expected_suffix": "你好", "next_preedit": "f", "action": {
            "type": "commit", "mode_badge": "", "text": "拟好", "delete_before_chars": 2
        }})
    });
    kb.key(F, Pressed);
    kb.key(F, Released);
    assert!(kb.events().is_empty());
    assert_eq!(
        kb.im_requests.iter().map(|r| r.0).collect::<Vec<_>>(),
        [
            "delete_surrounding_text",
            "set_preedit_string",
            "commit_string",
            "commit"
        ]
    );
    assert_eq!(&kb.im_requests[0].1[..4], &6u32.to_ne_bytes());
    assert_eq!(&kb.im_requests[1].1[4..6], b"f\0");
    assert_eq!(&kb.im_requests[2].1[4..10], "拟好".as_bytes());
    assert_eq!(kb.ime.preedit_text, "f");
    // A done with no new surrounding_text is not a confirmation.
    kb.im_event(Done);
    assert!(kb.ime.delivery.deadline().is_some());
    kb.im_event(Deactivate);
    kb.im_event(Done);
    assert!(kb.ime.delivery.deadline().is_none());
    assert!(kb.ime.preedit_text.is_empty());
    assert!(kb.events().is_empty());
    assert_eq!(kb.im_requests.len(), 4);
    daemon.join().unwrap();
}

#[test]
fn delivery_rechecks_queued_keys_and_repeats_after_voice_notification() {
    for queued in [false, true] {
        let mut kb = Keyboard::new();
        if queued {
            kb.queue_pair(F);
        } else {
            kb.ime.active_repeat = Some(RepeatState {
                keycode: F,
                next_fire: Instant::now(),
                interval: Duration::from_millis(40),
            });
        }
        let id = kb.ime.im.as_ref().unwrap().id().protocol_id();
        let compositor = kb.compositor(move |socket| {
            answer_sync(socket, vec![]);
            let mut voice = [0; 28]; // commit_string("ni"), commit(serial)
            socket.read_exact(&mut voice).unwrap();
            assert_eq!(&voice[12..15], b"ni\0");
            answer_sync(
                socket,
                pack(&[
                    id,
                    (8 << 16) | im_event_code("deactivate"),
                    id,
                    (8 << 16) | im_event_code("done"),
                ]),
            );
            answer_sync(socket, vec![]);
        });
        kb.ime.im_queue = kb.queue.take();
        kb.ime.commit_voice("ni");
        compositor.join().unwrap();
        kb.ime.drain_keyboard(&kb.qh);
        assert!(kb.ime.active_repeat.is_none());
        assert_eq!(kb.ime.uncertain_presses, u64::from(queued));
        assert!(kb.events().is_empty());
        assert!(kb.im_requests.is_empty());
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
    kb.ime.voice.reset(Phase::Confirm("hello".into()));
    kb.key(LEFT_ALT, Pressed);
    kb.key(ENTER, Pressed);
    assert!(matches!(kb.ime.voice.phase, Phase::Idle));
    kb.key(LEFT_ALT, Released);
    kb.key(ENTER, Released);
    kb.assert_no_shortcut();
    assert_eq!(&kb.im_requests[0].1[4..10], b"hello\0");
    assert_eq!(kb.im_requests[1].0, "commit");

    kb.key(RIGHT_ALT, Pressed);
    assert_eq!(kb.ime.voice.modifier, Some(RIGHT_ALT));
    kb.key(RIGHT_ALT, Released);
    assert!(kb.ime.voice.modifier.is_none());
    kb.assert_no_shortcut();
}

#[test]
fn consumed_alt_chords_keep_alt_private_until_a_real_app_shortcut() {
    let mut kb = Keyboard::new();
    // Even a voice binding on this same key must defer to the chord.
    kb.ime.voice.config.enabled = true;
    kb.ime.voice.config.hotkey = "LeftAlt".to_owned().try_into().unwrap();
    let daemon = serve(&mut kb, 3, |input| {
        let expected = [keysym::RETURN, keysym::BACKSPACE, b'f' as u32][input.seq as usize - 1];
        assert_eq!(input.key.keyval, expected);
        assert!(input.key.modifiers.alt);
        assert!(input.evidence.temporary_preedit);
        if expected == b'f' as u32 {
            serde_json::json!({"action": {"type": "pass_through", "mode_badge": ""}})
        } else {
            serde_json::json!({"action": {
                "type": "commit", "mode_badge": "", "text": "ok", "delete_before_chars": 0
            }})
        }
    });

    kb.key(LEFT_ALT, Pressed);
    for key in [ENTER, EVDEV_KEY_BACKSPACE] {
        kb.key(key, Pressed);
        assert!(kb.ime.grabbed_keys.contains(&key));
        assert_eq!(kb.ime.vk_mods.0 & kb.alt, 0);
        kb.key(key, Released);
        // A consumed command must not expose Alt or simulate Backspace.
        assert!(kb.events().is_empty());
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
    for (active, chromium, field) in [
        (false, true, Field::Ordinary),
        (true, false, Field::Ordinary),
        (true, true, Field::Private),
        (true, true, Field::Address),
        (true, true, Field::Unclassified),
    ] {
        let mut kb = Keyboard::new();
        kb.ime.active = active;
        kb.ime.chromium_client = chromium;
        kb.ime.field = field;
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
    kb.ime.active = false;
    kb.key(LEFT_ALT, Released);
    kb.assert_no_shortcut();

    kb.key(LEFT_ALT, Pressed);
    kb.ime.active = true;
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
fn personal_picker_only_sends_management_with_no_editor_events() {
    let mut kb = Keyboard::new();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    kb.ime.client = DaemonClient::new(path);
    let id = zeta_core::EditId {
        daemon_epoch: 7,
        session_id: "test".into(),
        focus_epoch: kb.ime.focus_epoch,
        composition_id: 4,
        revision: 9,
        op_seq: 12,
    };
    kb.ime.popup.last_content = Some(PopupContent::Candidates {
        composition: None,
        candidates: vec![],
        selected_index: 0,
        page_label: None,
        show_page_keys: false,
        grid: false,
    });
    kb.ime.collection = Some(Collection {
        id: id.clone(),
        word: PersonalKey {
            lang: PersonalLanguage::Chinese,
            text: "你好".into(),
            reading: vec!["ni".into(), "hao".into()],
        },
        heading: None,
        range: None,
        reading: None,
        message: None,
    });
    let ctrl_shift = {
        let map = kb.ime.xkb_state.as_ref().unwrap().get_keymap();
        (1 << map.mod_get_index(xkb::MOD_NAME_CTRL)) | (1 << map.mod_get_index(xkb::MOD_NAME_SHIFT))
    };
    let shortcut = |kb: &mut Keyboard| {
        kb.ime
            .xkb_state
            .as_mut()
            .unwrap()
            .update_mask(ctrl_shift, 0, 0, 0, 0, 0);
        kb.key(31, Pressed);
        kb.key(31, Released);
        kb.ime
            .xkb_state
            .as_mut()
            .unwrap()
            .update_mask(0, 0, 0, 0, 0, 0);
    };
    shortcut(&mut kb);
    assert!(
        kb.ime
            .collection
            .as_ref()
            .unwrap()
            .label(true)
            .unwrap()
            .contains("ni hao")
    );
    kb.key(ESC, Pressed);
    kb.key(ESC, Released);
    assert!(kb.ime.collection.as_ref().unwrap().range.is_none());
    shortcut(&mut kb);
    kb.key(106, Pressed); // Right trims the first syllable.
    kb.key(106, Released);
    // Rewrite the reading in the menu, including a local typo and backspace.
    for code in [19, 35, 30, 23, 14, 24] {
        // R h a i Backspace o
        kb.key(code, Pressed);
        kb.key(code, Released);
    }
    assert_eq!(
        kb.ime.collection.as_ref().unwrap().reading.as_deref(),
        Some("hao")
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    listener.set_nonblocking(false).unwrap();
    let server = std::thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        let DaemonRequest::Personal {
            command: PersonalCommand::Collect { key, picker },
        } = serde_json::from_str(&line).unwrap()
        else {
            panic!()
        };
        assert_eq!(picker, Some(id));
        assert_eq!(key.text, "好");
        assert_eq!(key.reading, ["hao"]);
        writeln!(
            stream.get_mut(),
            "{}",
            serde_json::json!({
                "op":"personal", "result":"pending", "entries":[], "next":null, "status":null
            })
        )
        .unwrap();
    });
    kb.key(ENTER, Pressed);
    kb.key(ENTER, Released);
    server.join().unwrap();
    assert!(kb.events().is_empty());
    assert!(kb.im_requests.is_empty());
    assert!(kb.ime.active_repeat.is_none());
    assert_eq!(
        kb.ime.collection.as_ref().unwrap().message,
        Some("已收录，等待保存")
    );
    kb.ime.reset_context();
    assert!(kb.ime.collection.is_none());
}
