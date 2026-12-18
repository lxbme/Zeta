use super::DaemonState;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, Lines};
use tokio::time::{sleep, timeout};
use zeta_asr::{Recorder, Transcriber};
use zeta_core::voice::{Provider, VoiceConfig};
use zeta_protocol::{VoiceCommand, VoiceEvent};

static MIC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const CLOSED: &str = "录音已取消";

fn cloud_allowed(app: &str, denied: &[String]) -> bool {
    let name = app.trim().to_ascii_lowercase();
    !name.is_empty()
        && !denied
            .iter()
            .any(|s| !s.is_empty() && name.contains(&s.to_ascii_lowercase()))
}

async fn check(
    state: &DaemonState,
    config: &VoiceConfig,
) -> Result<zeta_core::WindowInfo, &'static str> {
    let window = state.active_window.read().await.clone();
    let rt = state.runtime.read().await;
    if !config.enabled || config != &rt.config.voice {
        return Err("语音设置已变更，请重新录音");
    }
    if config.active_profile == Provider::Openrouter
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
    let original = check(state, config).await?;
    let saved_key = if config.active_profile == Provider::Openrouter
        && config.api_key_env == "OPENROUTER_API_KEY"
    {
        let rt = state.runtime.read().await;
        rt.config
            .llm
            .profiles
            .get("openrouter")
            .filter(|p| p.base_url.trim_end_matches('/') == "https://openrouter.ai/api/v1")
            .and_then(|p| p.api_key.clone())
    } else {
        None
    };
    let client = Transcriber::new(config, saved_key)?;
    let _permit = MIC.try_lock().map_err(|_| "已有语音任务")?;
    let mut recorder = Recorder::start()?;
    let limit = sleep(Duration::from_secs(config.max_duration_secs.into()));
    tokio::pin!(limit);
    loop {
        tokio::select! {
            biased;
            stop = command(lines, VoiceCommand::Stop) => {
                stop?;
                break;
            }
            _ = &mut limit => break,
            frame = recorder.next_frame() => {
                let (millis, level) = frame?;
                if millis % 80 == 0 {
                    send(writer, VoiceEvent::Level { millis, level }).await?;
                }
                if millis >= config.max_duration_secs * 1000 {
                    break;
                }
            }
        }
    }
    let wav = recorder.finish().await?;
    loop {
        check(state, config).await?;
        send(writer, VoiceEvent::Transcribing).await?;
        let attempt = async {
            let first = client.transcribe(&wav).await;
            if matches!(first, Err(zeta_asr::UNAVAILABLE)) {
                sleep(Duration::from_millis(500)).await;
                check(state, config).await?;
                client.transcribe(&wav).await
            } else {
                first
            }
        };
        tokio::pin!(attempt);
        let result = loop {
            tokio::select! {
                biased;
                // The release may race the duration limit. Ignore a redundant stop only.
                stop = command(lines, VoiceCommand::Stop) => stop?,
                result = &mut attempt => break result,
            }
        };
        match result {
            Ok(text) => {
                let same_window = original == *state.active_window.read().await;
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
