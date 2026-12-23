use super::DaemonState;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, Lines};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};
use zeta_asr::{Recorder, Transcriber};
use zeta_core::ZetaConfig;
use zeta_core::voice::{Provider, VoiceConfig};
use zeta_protocol::{ProfileProbeResult, VoiceCommand, VoiceEvent, VoiceKeyEdit, VoiceKeySource};

static MIC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const CLOSED: &str = "录音已取消";

fn cloud_allowed(app: &str, denied: &[String]) -> bool {
    let name = app.trim().to_ascii_lowercase();
    !name.is_empty()
        && !denied
            .iter()
            .any(|s| !s.is_empty() && name.contains(&s.to_ascii_lowercase()))
}

fn credential(
    cfg: &ZetaConfig,
    voice: &VoiceConfig,
    provider: Provider,
) -> (VoiceKeySource, Option<String>) {
    let (key, var) = match provider {
        Provider::Bailian => (&cfg.voice_keys.bailian, "DASHSCOPE_API_KEY"),
        Provider::Doubao => (&cfg.voice_keys.doubao, "DOUBAO_ASR_API_KEY"),
        Provider::Openrouter => (&cfg.voice_keys.openrouter, voice.api_key_env.as_str()),
        Provider::Custom => {
            return match cfg.voice_keys.custom_key(voice) {
                Some(key) => (VoiceKeySource::Saved, Some(key.into())),
                None => (VoiceKeySource::Missing, None),
            };
        }
    };
    if let Some(value) = key.as_ref().filter(|s| !s.trim().is_empty()) {
        return (VoiceKeySource::Saved, Some(value.clone()));
    }
    if let Some(value) = std::env::var(var).ok().filter(|s| !s.trim().is_empty()) {
        return (VoiceKeySource::Environment, Some(value));
    }
    if provider == Provider::Openrouter
        && var == "OPENROUTER_API_KEY"
        && let Some(value) = cfg
            .llm
            .profiles
            .get("openrouter")
            .filter(|p| p.base_url.trim_end_matches('/') == "https://openrouter.ai/api/v1")
            .and_then(|p| p.api_key.as_ref())
            .filter(|s| !s.trim().is_empty())
    {
        return (VoiceKeySource::Shared, Some(value.clone()));
    }
    (VoiceKeySource::Missing, None)
}

pub fn credentials(cfg: &ZetaConfig) -> BTreeMap<String, VoiceKeySource> {
    [
        ("bailian", Provider::Bailian),
        ("doubao", Provider::Doubao),
        ("openrouter", Provider::Openrouter),
        ("custom", Provider::Custom),
    ]
    .into_iter()
    .map(|(name, provider)| (name.into(), credential(cfg, &cfg.voice, provider).0))
    .collect()
}

pub fn apply_settings(
    cfg: &mut ZetaConfig,
    settings: Option<VoiceConfig>,
    key: Option<VoiceKeyEdit>,
) -> anyhow::Result<()> {
    let old = &cfg.voice;
    let mut voice = settings.unwrap_or_else(|| old.clone());
    let active = voice.active_profile;
    let selecting = active != old.active_profile || (voice.enabled && !old.enabled);
    let changing_env = active == Provider::Openrouter && voice.api_key_env != old.api_key_env;
    let clearing = key
        .as_ref()
        .is_some_and(|e| e.provider == active && e.key.trim().is_empty());
    cfg.voice_keys.clear_stale_custom_key(&voice);
    if let Some(edit) = key {
        cfg.voice_keys.set(&voice, edit.provider, &edit.key)?;
    }
    if active != Provider::Custom && credential(cfg, &voice, active).1.is_none() {
        if selecting || (changing_env && voice.enabled && !clearing) {
            anyhow::bail!("请先配置所选服务的 API Key");
        }
        if clearing {
            voice.enabled = false;
        }
    }
    cfg.voice = voice;
    Ok(())
}

pub async fn probe(
    state: &DaemonState,
    voice: VoiceConfig,
    key: Option<VoiceKeyEdit>,
) -> ProfileProbeResult {
    let start = Instant::now();
    let attempt = async {
        let mut cfg = state.runtime.read().await.config.clone();
        if let Some(edit) = key {
            if edit.provider != voice.active_profile {
                return Err("密钥与服务不匹配");
            }
            cfg.voice_keys
                .set(&voice, edit.provider, &edit.key)
                .map_err(|_| "密钥或地址格式无效")?;
        }
        let client = Transcriber::new(&voice, credential(&cfg, &voice, voice.active_profile).1)?;
        client.probe().await
    };
    let result = timeout(Duration::from_secs(5), attempt)
        .await
        .unwrap_or(Err("连接测试超时"));
    ProfileProbeResult {
        name: format!("{:?}", voice.active_profile),
        ok: result.is_ok(),
        detail: result.unwrap_or_else(|e| e).into(),
        latency_ms: start.elapsed().as_millis() as u64,
    }
}

async fn check(
    state: &DaemonState,
    config: &VoiceConfig,
    key: &Option<String>,
) -> Result<zeta_core::WindowInfo, &'static str> {
    let window = state.active_window.read().await.clone();
    let rt = state.runtime.read().await;
    if !config.enabled
        || config != &rt.config.voice
        || credential(&rt.config, config, config.active_profile).1 != *key
    {
        return Err("语音设置已变更，请重新录音");
    }
    if !config.is_local()
        && !cloud_allowed(&window.app_class, &rt.config.llm.privacy.cloud_deny_apps)
    {
        return Err("当前应用未知或受保护，已阻止云端语音");
    }
    Ok(window)
}

async fn send(
    writer: &mut (impl AsyncWrite + Unpin),
    event: VoiceEvent,
) -> Result<(), &'static str> {
    let mut data = serde_json::to_vec(&event).map_err(|_| CLOSED)?;
    data.push(b'\n');
    timeout(Duration::from_secs(1), writer.write_all(&data))
        .await
        .map_err(|_| CLOSED)?
        .map_err(|_| CLOSED)
}

async fn command(
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
    expected: VoiceCommand,
) -> Result<(), &'static str> {
    let line = lines.next_line().await.map_err(|_| CLOSED)?.ok_or(CLOSED)?;
    if serde_json::from_str(&line).ok() == Some(expected) {
        Ok(())
    } else {
        Err(CLOSED)
    }
}

pub async fn serve(
    state: &DaemonState,
    config: VoiceConfig,
    mut lines: Lines<impl AsyncBufRead + Unpin>,
    mut writer: impl AsyncWrite + Unpin,
) -> anyhow::Result<()> {
    if let Err(message) = run(state, &config, &mut lines, &mut writer).await {
        let _ = send(
            &mut writer,
            VoiceEvent::Failed {
                message: message.into(),
            },
        )
        .await;
    }
    Ok(())
}

async fn run(
    state: &DaemonState,
    config: &VoiceConfig,
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
    writer: &mut (impl AsyncWrite + Unpin),
) -> Result<(), &'static str> {
    let key = credential(
        &state.runtime.read().await.config,
        config,
        config.active_profile,
    )
    .1;
    let original = check(state, config, &key).await?;
    let client = Transcriber::new(config, key.clone())?;
    let permit = MIC.try_lock().map_err(|_| "已有语音任务")?;
    // A device lookup may outlive a short press or the entire client connection.
    let mut recorder = tokio::select! {
        biased;
        stop = command(lines, VoiceCommand::Stop) => {
            stop?;
            return Err("录音太短，请重新说话");
        }
        recorder = Recorder::<crate::platform::Capture>::start(config.input_device.as_ref()) => recorder?,
    };
    let streaming = config.active_profile.streaming();
    // Bound any startup backlog by the recording limit, including the final short packet.
    let capacity = config.max_duration_secs as usize * 10 + 1;
    let (tx, rx) = mpsc::channel(capacity);
    let (preview_tx, mut previews) = watch::channel(String::new());
    let allowed = || async {
        let window = check(state, config, &key).await?;
        if window.app_class != original.app_class {
            return Err("窗口已切换，已停止上传");
        }
        Ok(())
    };
    let mut live = Some(Box::pin(client.stream(
        &state.voice_pool,
        rx,
        preview_tx,
        allowed,
    )));
    let mut early = None;
    let limit = sleep(Duration::from_secs(config.max_duration_secs.into()));
    tokio::pin!(limit);
    let mut sent = 0;
    const PACKET: usize = 3200; // 100 ms at 16 kHz, mono S16LE
    loop {
        tokio::select! {
            biased;
            stop = command(lines, VoiceCommand::Stop) => {
                stop?;
                break;
            }
            _ = &mut limit => break,
            result = live.as_mut().unwrap(), if streaming && early.is_none() => {
                // Keep capturing on connection failure. Retry uses this exact audio.
                early = Some(result);
            }
            frame = recorder.next_frame() => {
                let (millis, level) = frame?;
                if streaming && early.is_none() && recorder.pcm().len() >= sent + PACKET {
                    allowed().await?;
                    let _ = tx.try_send(recorder.pcm()[sent..sent+PACKET].to_vec());
                    sent += PACKET;
                }
                if millis % 80 == 0 {
                    send(writer, VoiceEvent::Level { millis, level }).await?;
                    if previews.has_changed().unwrap_or(false) {
                        let text = previews.borrow_and_update().clone();
                        send(writer, VoiceEvent::Preview { text }).await?;
                    }
                }
                if millis >= config.max_duration_secs * 1000 { break; }
            }
        }
    }
    let pcm = recorder.finish_pcm(config.max_duration_secs).await?;
    drop(permit);
    if streaming && early.is_none() {
        for chunk in pcm[sent..].chunks(PACKET) {
            let _ = tx.try_send(chunk.to_vec());
        }
    }
    drop(tx);
    let wav = if streaming {
        None
    } else {
        Some(zeta_asr::encode(&pcm)?)
    };
    let mut retry = false;
    loop {
        check(state, config, &key).await?;
        send(writer, VoiceEvent::Transcribing).await?;
        let attempt = async {
            if let Some(wav) = &wav {
                let first = client.transcribe(wav).await;
                return if matches!(first, Err(zeta_asr::UNAVAILABLE)) {
                    sleep(Duration::from_millis(500)).await;
                    check(state, config, &key).await?;
                    client.transcribe(wav).await
                } else {
                    first
                };
            }
            let run = async {
                if !retry {
                    return match early.take() {
                        Some(result) => result,
                        None => live.take().ok_or(CLOSED)?.await,
                    };
                }
                let (tx, rx) = mpsc::channel(capacity);
                for chunk in pcm.chunks(PACKET) {
                    tx.try_send(chunk.to_vec()).map_err(|_| "录音过长")?;
                }
                drop(tx);
                let (preview, _) = watch::channel(String::new());
                client.stream(&state.voice_pool, rx, preview, allowed).await
            };
            timeout(Duration::from_secs(config.timeout_secs.into()), run)
                .await
                .map_err(|_| "识别超时")?
        };
        let result = {
            tokio::pin!(attempt);
            loop {
                tokio::select! {
                    biased;
                    stop = command(lines, VoiceCommand::Stop) => stop?,
                    result = &mut attempt => break result,
                }
            }
        };
        retry = true;
        let current = check(state, config, &key).await?;
        match result {
            Ok(text) => {
                let same_window = original == current;
                return send(writer, VoiceEvent::Text { text, same_window }).await;
            }
            Err(message) => {
                send(
                    writer,
                    VoiceEvent::Retryable {
                        message: message.into(),
                    },
                )
                .await?;
                timeout(
                    Duration::from_secs(120),
                    command(lines, VoiceCommand::Retry),
                )
                .await
                .map_err(|_| "录音已过期")??;
            }
        }
    }
}

#[test]
fn cloud_privacy_fails_closed() {
    let deny = vec!["kitty".into()];
    assert!(!cloud_allowed("", &deny));
    assert!(!cloud_allowed("org.Kitty", &deny));
    assert!(cloud_allowed("org.editor", &deny));
}

#[test]
fn selecting_an_unconfigured_cloud_service_does_not_replace_custom() {
    let mut cfg = ZetaConfig::default();
    cfg.voice.active_profile = Provider::Custom;
    cfg.voice.enabled = true;
    let mut v = cfg.voice.clone();
    v.active_profile = Provider::Openrouter;
    v.api_key_env = "ZETA_TEST_UNSET_VOICE_TOKEN_75F113".into();
    assert!(apply_settings(&mut cfg, Some(v.clone()), None).is_err());
    assert!(cfg.voice.is_local());
    let edit = |key: &str| {
        Some(VoiceKeyEdit {
            provider: Provider::Openrouter,
            key: key.into(),
        })
    };
    apply_settings(&mut cfg, Some(v), edit("test-override")).unwrap();
    assert!(cfg.voice.enabled && !cfg.voice.is_local());
    assert!(matches!(
        credentials(&cfg)["openrouter"],
        VoiceKeySource::Saved
    ));
    assert!(
        !serde_json::to_string(&credentials(&cfg))
            .unwrap()
            .contains("test-override")
    );
    apply_settings(&mut cfg, None, edit("")).unwrap();
    assert!(!cfg.voice.enabled);
}

#[test]
fn saved_credentials_survive_restart_but_never_appear_in_public_voice_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = ZetaConfig::default();
    cfg.voice.active_profile = Provider::Custom;
    cfg.voice.custom_base_url = "https://voice.example.org/v1".into();
    let edit = |provider, key: &str| {
        Some(VoiceKeyEdit {
            provider,
            key: key.into(),
        })
    };
    apply_settings(&mut cfg, None, edit(Provider::Custom, "custom-token")).unwrap();
    apply_settings(&mut cfg, None, edit(Provider::Doubao, "doubao-token")).unwrap();
    cfg.save_to(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    let saved = ZetaConfig::load_or_default(Some(&path)).unwrap();
    assert_eq!(
        credential(&saved, &saved.voice, Provider::Custom)
            .1
            .as_deref(),
        Some("custom-token")
    );
    assert_eq!(
        credential(&saved, &saved.voice, Provider::Doubao)
            .1
            .as_deref(),
        Some("doubao-token")
    );
    let mut other = saved.voice.clone();
    other.custom_base_url = "https://other.example.org/v1".into();
    assert!(credential(&saved, &other, Provider::Custom).1.is_none());
    let push = zeta_protocol::DaemonResponse::VoiceSettings {
        config: saved.voice.clone(),
    };
    let request = zeta_protocol::DaemonRequest::VoiceStart {
        config: saved.voice,
    };
    let public = serde_json::to_string(&(push, request)).unwrap();
    assert!(!public.contains("custom-token") && !public.contains("doubao-token"));
}
