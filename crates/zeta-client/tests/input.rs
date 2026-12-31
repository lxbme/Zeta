#![cfg(feature = "input")]
use zeta_client::input::Push;
use zeta_protocol::DaemonResponse;
use zeta_types::input::Update;

#[test]
fn controls_cannot_be_delivered_as_editor_events() {
    assert!(Push::try_from(DaemonResponse::OK).is_err());
    assert!(Push::try_from(DaemonResponse::NoUpdate).is_err());
    let hint = DaemonResponse::SemanticHint {
        revision: 7,
        hint: "提示".into(),
        mode_badge: String::new(),
    };
    assert!(matches!(
        Push::try_from(hint),
        Ok(Push::Input(Update::Hint { revision: 7, .. }))
    ));
}

#[cfg(unix)]
#[test]
fn input_client_preserves_v1_and_never_sends_sensitive_text() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use zeta_client::input::InputClient;
    use zeta_protocol::DaemonRequest;
    use zeta_types::{
        KeyModifiers,
        input::{KeyInput, LogicalKey},
        keysym,
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("input.sock");
    let listener = UnixListener::bind(&root).unwrap();
    let mut client = InputClient::new(root, "editor".into());
    client.set_app_class("WindowsTerminal.exe".into());
    let server = std::thread::spawn(move || {
        let mut socket = BufReader::new(listener.accept().unwrap().0);
        let mut focus = String::new();
        socket.read_line(&mut focus).unwrap();
        assert!(matches!(
            serde_json::from_str(&focus).unwrap(),
            DaemonRequest::FocusIn { app_class, .. } if app_class == "WindowsTerminal.exe"
        ));
        writeln!(
            socket.get_mut(),
            "{}",
            serde_json::to_string(&DaemonResponse::OK).unwrap()
        )
        .unwrap();
        for sensitive in [false, true] {
            let mut line = String::new();
            socket.read_line(&mut line).unwrap();
            let DaemonRequest::KeyEvent {
                session_id,
                keyval,
                modifiers,
                is_password,
                surrounding_before,
                learning_receipts,
                app_class,
                ..
            } = serde_json::from_str(&line).unwrap()
            else {
                panic!("unexpected wire message")
            };
            assert_eq!(session_id, "editor");
            assert_eq!(is_password, sensitive);
            assert_eq!(keyval, if sensitive { 0 } else { keysym::TAB });
            assert_eq!(modifiers, KeyModifiers::none());
            assert_eq!(surrounding_before.as_deref(), (!sensitive).then_some("林"));
            assert_eq!(learning_receipts, !sensitive);
            assert_eq!(
                app_class.as_deref(),
                (!sensitive).then_some("WindowsTerminal.exe")
            );
            writeln!(
                socket.get_mut(),
                r#"{{"op":"action","action":{{"type":"pass_through","mode_badge":""}}}}"#
            )
            .unwrap();
        }
    });
    assert_eq!(client.try_focus(false), Some(false));
    assert!(
        client
            .key(KeyInput::Key {
                logical: LogicalKey::Tab,
                modifiers: KeyModifiers::none(),
                before: Some("林")
            })
            .is_some()
    );
    assert!(client.key(KeyInput::Password).is_some());
    server.join().unwrap();
}

#[test]
fn only_interaction_options_reach_the_editor_and_the_full_snapshot_stays_in_the_handshake() {
    use std::io::Cursor;
    use zeta_client::input::InputClient;
    use zeta_protocol::DaemonRequest;
    use zeta_types::voice::{Provider, VoiceConfig};
    let mut client = InputClient::new("unused".into(), "session".into());
    let config = VoiceConfig {
        enabled: true,
        active_profile: Provider::Custom,
        ..Default::default()
    };
    let update = |config| {
        let Push::VoiceSettings(settings) =
            Push::try_from(DaemonResponse::VoiceSettings { config }).unwrap()
        else {
            panic!()
        };
        settings
    };
    let options = client.update_voice(update(config.clone())).unwrap();
    assert!(options.enabled && options.local);
    assert!(client.update_voice(update(config.clone())).is_none());
    let changed = VoiceConfig {
        custom_model: "another-model".into(),
        ..config
    };
    assert_eq!(
        client.update_voice(update(changed.clone())).unwrap(),
        options
    );
    let stream = client.voice(Cursor::new(Vec::new())).unwrap();
    assert!(
        matches!(serde_json::from_slice(stream.transport().get_ref()),Ok(DaemonRequest::VoiceStart{config}) if config==changed)
    );
}
