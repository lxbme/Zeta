#![cfg(all(windows, feature = "input"))]
use std::{path::PathBuf, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zeta_client::input::InputClient;
use zeta_protocol::{DaemonRequest, ipc::AsyncIpcListener};
use zeta_types::input::{KeyInput, LogicalKey};

#[tokio::test]
async fn disconnect_does_not_replay_a_key_and_next_key_reconnects() {
    let name = PathBuf::from(format!(r"\\.\pipe\zeta-keys-{}", std::process::id()));
    let mut server = AsyncIpcListener::bind(&name).unwrap();
    let client = tokio::task::spawn_blocking(move || {
        let mut input = InputClient::new(name, "lost-reply".into());
        for ch in ['a', 'b'] {
            let key = KeyInput::Key {
                logical: LogicalKey::Character(ch),
                modifiers: zeta_types::KeyModifiers::none(),
                before: None,
            };
            assert!(input.key(key).is_none());
        }
    });
    let mut keys = vec![];
    for _ in 0..2 {
        let mut stream = BufReader::new(
            tokio::time::timeout(Duration::from_secs(3), server.accept())
                .await
                .unwrap()
                .unwrap(),
        );
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let DaemonRequest::KeyEvent { keyval, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("expected a key")
        };
        keys.push(keyval);
        if keys.len() == 2 {
            stream.write_all(b"{\"op\":\"no_update\"}\n").await.unwrap();
        }
    }
    drop(server);
    client.await.unwrap();
    assert_eq!(keys, [97, 98]);
}

#[tokio::test]
async fn subscription_keeps_a_partial_message_without_waiting_for_the_peer() {
    let name = PathBuf::from(format!(r"\\.\pipe\zeta-push-{}", std::process::id()));
    let mut server = AsyncIpcListener::bind(&name).unwrap();
    let (resume, done) = tokio::sync::oneshot::channel();
    let client = tokio::task::spawn_blocking(move || {
        let mut input = InputClient::new(name, "events".into());
        let (mut feed, options) = input.events().unwrap();
        assert!(options.enabled);
        assert!(feed.try_read().unwrap().is_none());
        resume.send(()).unwrap();
        for _ in 0..100 {
            if let Some(zeta_client::input::Push::VoiceSettings(_)) = feed.try_read().unwrap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("missing settings");
    });
    let mut stream = BufReader::new(server.accept().await.unwrap());
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    stream.write_all(b"{\"op\":\"ok\"}\n{\"op\":\"voice_settings\",\"config\":{\"enabled\":true}}\n{\"op\":\"voice_set").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), done)
        .await
        .unwrap()
        .unwrap();
    stream.write_all(b"tings\",\"config\":{}}\n").await.unwrap();
    client.await.unwrap();
}
