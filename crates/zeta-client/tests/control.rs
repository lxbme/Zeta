#![cfg(all(unix, feature = "control"))]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use zeta_client::control::ControlClient;
use zeta_protocol::{DaemonRequest, DaemonResponse};
use zeta_types::{InputMode, SemanticApplyMode};

#[test]
fn management_rejects_editor_replies_without_printing_their_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let client = ControlClient::new(path);
    let status = DaemonResponse::Status {
        protocol_version: 1,
        active_sessions: 3,
        window_tracker: "test".into(),
        hyprland_class: "writer".into(),
        hyprland_title: String::new(),
        pinyin_engine: "rime".into(),
        llm_profile: "disabled".into(),
        input_mode: InputMode::StreamReplace,
        semantic_enabled: false,
        semantic_apply_mode: SemanticApplyMode::Suggest,
        cloud_budget_tripped: false,
        last_reload_error: None,
    };
    let expected = serde_json::to_value(&status).unwrap();
    let server = std::thread::spawn(move || {
        for reply in [
            status,
            DaemonResponse::SemanticHint {
                revision: 3,
                hint: "private text".into(),
                mode_badge: String::new(),
            },
            DaemonResponse::Error {
                message: "reset failed".into(),
            },
        ] {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let request: DaemonRequest = serde_json::from_str(&line).unwrap();
            match reply {
                DaemonResponse::Status { .. } => assert!(matches!(request, DaemonRequest::Status)),
                DaemonResponse::SemanticHint { .. } => {
                    assert!(matches!(request, DaemonRequest::GetConfig))
                }
                _ => assert!(matches!(request, DaemonRequest::ResetStats)),
            }
            writeln!(
                stream.get_mut(),
                "{}",
                serde_json::to_string(&reply).unwrap()
            )
            .unwrap();
        }
    });
    assert_eq!(
        serde_json::to_value(client.get_status().unwrap()).unwrap(),
        expected
    );
    assert!(!client.get_config().unwrap_err().contains("private text"));
    assert_eq!(client.reset_stats().unwrap_err(), "reset failed");
    server.join().unwrap();
}
