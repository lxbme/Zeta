#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    net::{TcpListener, UnixStream},
    process::{Child, Command},
    time::{sleep, timeout},
};
use zeta_core::voice::{InputDevice, Provider, VoiceConfig};
use zeta_protocol::{DaemonRequest, VoiceCommand, VoiceEvent};

async fn event(lines: &mut Lines<BufReader<UnixStream>>) -> VoiceEvent {
    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap()
}

async fn respond(listener: &TcpListener, status: &str, body: &str) -> Vec<u8> {
    let (socket, _) = listener.accept().await.unwrap();
    let mut http = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(http.read_line(&mut headers).await.unwrap() > 0);
    }
    let headers = headers.to_ascii_lowercase();
    assert!(headers.starts_with("post /v1/audio/transcriptions "));
    assert!(headers.contains("multipart/form-data"));
    assert!(!headers.contains("authorization"));
    let len = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut data = vec![0; len];
    http.read_exact(&mut data).await.unwrap();
    let text = String::from_utf8_lossy(&data);
    assert!(text.contains("Qwen/Qwen3-ASR-1.7B"));
    assert!(text.contains("name=\"file\""));
    let offset = data.windows(4).position(|w| w == b"RIFF").unwrap();
    let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    http.write_all(response.as_bytes()).await.unwrap();
    data[offset..offset + size + 8].to_vec()
}

async fn launch(root: &Path, config: VoiceConfig) -> (Child, std::path::PathBuf) {
    let file = root.join("config.toml");
    let socket = root.join("ime.sock");
    let mut cfg = zeta_core::ZetaConfig {
        voice: config,
        ..Default::default()
    };
    cfg.llm.active_profile = "disabled".into();
    cfg.save_to(&file).unwrap();
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_zeta-daemon"))
        .env_clear()
        .env("HOME", root)
        .env("PATH", root)
        .env("XDG_DATA_HOME", root)
        .arg("--mock-pinyin")
        .arg("--config")
        .arg(file)
        .arg("--socket")
        .arg(&socket)
        .kill_on_drop(true)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !socket.exists() {
        assert!(daemon.try_wait().unwrap().is_none());
        sleep(Duration::from_millis(10)).await;
    }
    (daemon, socket)
}

#[tokio::test]
async fn dictation_retries_identical_audio_and_disconnect_cancels() {
    timeout(Duration::from_secs(15), exercise_dictation())
        .await
        .unwrap();
}

async fn exercise_dictation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mic = root.join("pw-record");
    // Synthetic PCM and a blocking read. No desktop, hardware or API key required.
    fs::write(
        &mic,
        r#"#!/bin/sh
echo "$@" > "$HOME/args"
/usr/bin/head -c 15680 /dev/zero | /usr/bin/tr '\000' '\010'
exec /usr/bin/sleep 10
"#,
    )
    .unwrap();
    fs::set_permissions(&mic, fs::Permissions::from_mode(0o700)).unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = VoiceConfig {
        enabled: true,
        active_profile: Provider::Custom,
        custom_base_url: format!("http://{}/v1", http.local_addr().unwrap()),
        ..Default::default()
    };
    let (mut daemon, socket) = launch(root, config.clone()).await;
    let start = serde_json::to_string(&DaemonRequest::VoiceStart {
        config: config.clone(),
    })
    .unwrap()
        + "\n";
    let connect = || async {
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        stream.write_all(start.as_bytes()).await.unwrap();
        BufReader::new(stream).lines()
    };
    let mut cancelled = connect().await;
    assert!(matches!(
        event(&mut cancelled).await,
        VoiceEvent::Level { .. }
    ));
    drop(cancelled);
    let args = fs::read_to_string(root.join("args")).unwrap();
    assert!(!args.contains("--target") && args.contains("state.restore-target = false"));
    assert!(
        timeout(Duration::from_millis(150), http.accept())
            .await
            .is_err()
    );
    let mut lines = connect().await;
    loop {
        let VoiceEvent::Level { millis, .. } = event(&mut lines).await else {
            panic!("missing volume")
        };
        if millis >= 480 {
            break;
        }
    }
    let stop = serde_json::to_string(&VoiceCommand::Stop).unwrap() + "\n";
    lines
        .get_mut()
        .get_mut()
        .write_all(stop.as_bytes())
        .await
        .unwrap();
    while !matches!(event(&mut lines).await, VoiceEvent::Transcribing) {}
    let wav = respond(&http, "503 Unavailable", "{}").await;
    // 24 full frames plus the final 10 ms still in flight at key release.
    assert_eq!(wav.len(), 44 + 15680);
    assert_eq!(wav, respond(&http, "429 Busy", "{}").await);
    assert!(matches!(
        event(&mut lines).await,
        VoiceEvent::Retryable { .. }
    ));
    let mut another = connect().await;
    assert!(matches!(
        event(&mut another).await,
        VoiceEvent::Level { .. }
    ));
    drop(another);
    let retry = serde_json::to_string(&VoiceCommand::Retry).unwrap() + "\n";
    lines
        .get_mut()
        .get_mut()
        .write_all(retry.as_bytes())
        .await
        .unwrap();
    assert!(matches!(event(&mut lines).await, VoiceEvent::Transcribing));
    assert_eq!(
        wav,
        respond(&http, "200 OK", r#"{"text":"你好 Zeta"}"#).await
    );
    assert!(matches!(event(&mut lines).await, VoiceEvent::Text{text,..} if text=="你好 Zeta"));
    assert!(lines.next_line().await.unwrap().is_none());
    // No compositor in this fixture, so the active application is unknown.
    // The same provider must become subject to the cloud guard on a remote URL.
    let remote = VoiceConfig {
        custom_base_url: "https://asr.example.invalid/v1".into(),
        ..config
    };
    let mut control = UnixStream::connect(&socket).await.unwrap();
    let patch = DaemonRequest::UpdateRuntimeConfig {
        patch: zeta_protocol::RuntimeConfigPatch {
            voice: Some(remote.clone()),
            ..Default::default()
        },
        persist: false,
    };
    let data = serde_json::to_string(&patch).unwrap() + "\n";
    control.write_all(data.as_bytes()).await.unwrap();
    let result = BufReader::new(control)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        serde_json::from_str(&result),
        Ok(zeta_protocol::DaemonResponse::Config { .. })
    ));
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    let start =
        serde_json::to_string(&DaemonRequest::VoiceStart { config: remote }).unwrap() + "\n";
    stream.write_all(start.as_bytes()).await.unwrap();
    let denied = event(&mut BufReader::new(stream).lines()).await;
    assert!(matches!(denied, VoiceEvent::Failed{message} if message.contains("已阻止云端语音")));
    daemon.kill().await.unwrap();
}

#[tokio::test]
async fn selected_input_never_falls_back_or_uploads_a_disconnected_recording() {
    timeout(Duration::from_secs(10), exercise_pinned_input())
        .await
        .unwrap();
}

async fn exercise_pinned_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let graph = root.join("graph");
    let dump = root.join("pw-dump");
    let mic = root.join("pw-record");
    fs::write(
        &dump,
        r#"#!/bin/sh
if [ -f "$HOME/hold" ]; then
    echo started > "$HOME/started"
    exec /usr/bin/sleep 3
fi
exec /usr/bin/cat "$HOME/graph"
"#,
    )
    .unwrap();
    fs::write(
        &mic,
        r#"#!/bin/sh
echo "$@" > "$HOME/args"
/usr/bin/head -c 12800 /dev/zero | /usr/bin/tr '\000' '\010'
exec /usr/bin/sleep 10
"#,
    )
    .unwrap();
    for bin in [&dump, &mic] {
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = VoiceConfig {
        enabled: true,
        active_profile: Provider::Custom,
        custom_base_url: format!("http://{}/v1", http.local_addr().unwrap()),
        input_device: Some(InputDevice {
            id: "external".into(),
            label: "External mic".into(),
        }),
        ..Default::default()
    };
    let (mut daemon, socket) = launch(root, config.clone()).await;
    let start = serde_json::to_string(&DaemonRequest::VoiceStart { config }).unwrap() + "\n";
    let connect = || async {
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        stream.write_all(start.as_bytes()).await.unwrap();
        BufReader::new(stream).lines()
    };
    fs::write(&graph, "[]").unwrap();
    // Escape during discovery must release the microphone for a new attempt.
    fs::write(root.join("hold"), "").unwrap();
    let cancelled = connect().await;
    while !root.join("started").exists() {
        sleep(Duration::from_millis(5)).await;
    }
    drop(cancelled);
    fs::remove_file(root.join("hold")).unwrap();
    sleep(Duration::from_millis(60)).await;
    let mut missing = connect().await;
    assert!(
        matches!(event(&mut missing).await, VoiceEvent::Failed { message } if message.contains("未连接"))
    );
    assert!(!root.join("args").exists());
    let source = |serial: u64| {
        serde_json::json!([{
            "type":"PipeWire:Interface:Node", "info":{"props":{
                "media.class":"Audio/Source", "node.name":"external", "object.serial":serial
            }}
        }])
        .to_string()
    };
    for serial in [42, 57] {
        fs::write(&graph, source(serial)).unwrap();
        let mut lines = connect().await;
        while !matches!(
            event(&mut lines).await,
            VoiceEvent::Level { millis: 400, .. }
        ) {}
        let args = fs::read_to_string(root.join("args")).unwrap();
        assert!(args.contains(&format!("--target {serial} ")), "{args}");
        assert!(
            args.contains("node.dont-fallback = true")
                && args.contains("node.dont-reconnect = true")
        );
        // The source vanishes just as Stop arrives, before pw-record signals EOF.
        // Reappearing with the same name cannot rescue the old session.
        fs::write(
            &graph,
            if serial == 42 {
                "[]".into()
            } else {
                source(58)
            },
        )
        .unwrap();
        let stop = serde_json::to_string(&VoiceCommand::Stop).unwrap() + "\n";
        lines
            .get_mut()
            .get_mut()
            .write_all(stop.as_bytes())
            .await
            .unwrap();
        assert!(
            matches!(event(&mut lines).await, VoiceEvent::Failed{message} if message.contains("断开"))
        );
        assert!(lines.next_line().await.unwrap().is_none());
    }
    assert!(
        timeout(Duration::from_millis(100), http.accept())
            .await
            .is_err()
    );
    daemon.kill().await.unwrap();
}
