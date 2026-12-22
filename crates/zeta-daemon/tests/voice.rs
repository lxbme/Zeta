#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, process::Stdio, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    net::{TcpListener, UnixStream},
    process::Command,
    time::{sleep, timeout},
};
use zeta_core::voice::{Provider, VoiceConfig};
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
    fs::write(&mic, "#!/bin/sh\n/usr/bin/head -c 15680 /dev/zero | /usr/bin/tr '\\000' '\\010'\nexec /usr/bin/sleep 10\n").unwrap();
    fs::set_permissions(&mic, fs::Permissions::from_mode(0o700)).unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = VoiceConfig {
        enabled: true,
        active_profile: Provider::Custom,
        custom_base_url: format!("http://{}/v1", http.local_addr().unwrap()),
        ..Default::default()
    };
    let file = root.join("config.toml");
    let socket = root.join("ime.sock");
    let mut cfg = zeta_core::ZetaConfig {
        voice: config.clone(),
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
