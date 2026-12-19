#![cfg(unix)]

use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::Command,
    time::{sleep, timeout},
};
use zeta_core::ZetaConfig;
use zeta_protocol::{DaemonRequest, DaemonResponse, LocalBackendMode};

async fn request(stream: &mut BufReader<UnixStream>, req: DaemonRequest) -> DaemonResponse {
    let line = serde_json::to_string(&req).unwrap() + "\n";
    stream.get_mut().write_all(line.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_line(&mut reply).await.unwrap();
    serde_json::from_str(&reply).unwrap()
}

#[tokio::test]
async fn deleting_an_endpoint_does_not_reassign_either_layer() {
    timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("config.toml");
        let socket = root.join("ime.sock");
        let mut cfg = ZetaConfig::default();
        cfg.llm.active_profile = "local_llamacpp".into();
        cfg.llm.semantic_verifier.enabled = false;
        cfg.llm.semantic_verifier.profile = "openrouter".into();
        cfg.save_to(&file).unwrap();
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_zeta-daemon"))
            .env_clear()
            .env("HOME", root)
            .env("XDG_DATA_HOME", root)
            .arg("--mock-pinyin")
            .arg("--config")
            .arg(&file)
            .arg("--socket")
            .arg(&socket)
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        while !socket.exists() {
            assert!(daemon.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
        let mut stream = BufReader::new(UnixStream::connect(&socket).await.unwrap());
        let reply = request(
            &mut stream,
            DaemonRequest::DeleteLlmProfile {
                name: "openrouter".into(),
                persist: true,
            },
        )
        .await;
        assert!(matches!(reply, DaemonResponse::Models { .. }));
        // A stale picker must not fall back to the remaining Ollama endpoint.
        let reply = request(
            &mut stream,
            DaemonRequest::SelectLocalBackend {
                mode: LocalBackendMode::ExternalOllama,
                model_id: None,
                ollama_profile: Some("openrouter".into()),
                persist: true,
            },
        )
        .await;
        assert!(matches!(reply, DaemonResponse::Error { .. }));
        let saved = ZetaConfig::load_or_default(Some(&file)).unwrap().llm;
        assert!(!saved.profiles.contains_key("openrouter"));
        assert_eq!(saved.active_profile, "local_llamacpp");
        assert_eq!(saved.semantic_verifier.profile, "disabled");
        assert!(!saved.semantic_verifier.enabled);
        daemon.kill().await.unwrap();
    })
    .await
    .unwrap();
}
