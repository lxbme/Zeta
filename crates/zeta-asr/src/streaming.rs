use super::{Transcriber, UNAVAILABLE};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    sync::{Mutex, mpsc, watch},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Error, Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig,
    },
};
use uuid::Uuid;
use zeta_types::voice::{Provider, QwenModel, VoiceConfig};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Result<T> = std::result::Result<T, &'static str>;
const DOUBAO: &str = "wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime";
const FORMAT: &str = "流式识别响应无效";
const DISCONNECTED: &str = "语音服务连接中断";
const DENIED: &str = "识别服务鉴权失败";
const MAX_TEXT: usize = 256 * 1024;

// Only an acknowledged task-finished socket may be lent out again.
// Do not share a socket between workspaces or different credentials.
struct Idle {
    endpoint: String,
    key: String,
    id: Uuid,
    socket: Socket,
}

#[derive(Clone, Default)]
pub struct ConnectionPool(Arc<Mutex<Option<Idle>>>);

impl ConnectionPool {
    async fn put(&self, endpoint: String, key: String, socket: Socket) {
        let id = Uuid::new_v4();
        *self.0.lock().await = Some(Idle {
            endpoint,
            key,
            socket,
            id,
        });
        let pool = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let mut slot = pool.0.lock().await;
            if slot.as_ref().is_some_and(|v| v.id == id) {
                *slot = None;
            }
        });
    }

    pub async fn clear(&self) {
        self.0.lock().await.take();
    }
}

fn json_msg(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

fn service_error(code: &str) -> &'static str {
    let code = code.to_ascii_lowercase();
    if code.contains("auth") || code.contains("apikey") || code.contains("forbidden") {
        DENIED
    } else if code.contains("limit") || code.contains("quota") || code.contains("throttl") {
        "语音服务额度或并发已达上限"
    } else {
        "识别请求被拒绝，请检查模型权限与配置"
    }
}

fn task_start(config: &VoiceConfig, id: &str) -> Value {
    if config.active_profile == Provider::Bailian {
        let mut params = json!({
            "format": "pcm",
            "sample_rate": 16000,
            "disfluency_removal_enabled": config.bailian.smoothing,
        });
        if config.bailian.model == QwenModel::Message {
            params["intermediate_result_enabled"] = true.into();
        }
        json!({"header":{"action":"run-task","task_id":id,"streaming":"duplex"},
            "payload":{"input":{},"task_group":"audio","task":"asr","function":"recognition",
                "model":config.bailian.model,"parameters":params}})
    } else {
        let mut start = json!({"type":"session.create","event_id":id,"session":{"type":"transcription",
            "audio":{"input":{"format":{"type":"pcm","rate":16000},
                "transcription":{"model":"seed-asr-realtime-2.0","delay":config.doubao_delay},
                "turn_detection":null}}}});
        if config.doubao_smoothing {
            start["extension"] = json!({"request": {"enable_ddc": true}});
        }
        start
    }
}

fn audio_message(ali: bool, chunk: Vec<u8>) -> Message {
    if ali {
        Message::Binary(chunk.into())
    } else {
        json_msg(
            json!({"type":"input_audio_buffer.append","event_id":Uuid::new_v4().to_string(),
            "audio":STANDARD.encode(chunk)}),
        )
    }
}

fn finish_message(ali: bool, id: &str) -> Message {
    json_msg(if ali {
        json!({"header":{"action":"finish-task","task_id":id,"streaming":"duplex"},"payload":{"input":{}}})
    } else {
        json!({"type":"input_audio_buffer.commit","event_id":Uuid::new_v4().to_string()})
    })
}

fn event_name<'a>(v: &'a Value, ali: bool, id: &str) -> Result<&'a str> {
    if ali {
        let header = &v["header"];
        if header["task_id"].as_str().is_some_and(|x| x != id) {
            return Err(FORMAT);
        }
        let name = header["event"].as_str().ok_or(FORMAT)?;
        if name == "task-failed" {
            return Err(service_error(
                header["error_code"].as_str().unwrap_or_default(),
            ));
        }
        Ok(name)
    } else {
        let name = v["type"].as_str().ok_or(FORMAT)?;
        if name == "error" || name.ends_with(".failed") {
            return Err(service_error(
                v["error"]["code"].as_str().unwrap_or_default(),
            ));
        }
        Ok(name)
    }
}

// Partial transcripts are replaceable. Only sentence finals survive a revision.
// A server-side pause can end a sentence without ending the user's dictation.
#[derive(Default)]
struct Transcript {
    finals: BTreeMap<u64, String>,
}

enum Update {
    Skip,
    Preview(String),
    Done(String),
}

fn text(v: &Value) -> Result<String> {
    Ok(v.as_str().ok_or(FORMAT)?.replace(char::is_control, " "))
}

impl Transcript {
    fn accept(&mut self, event: &str, msg: &Value, released: bool) -> Result<Update> {
        let preview = match event {
            "result-generated" => {
                let sentence = &msg["payload"]["output"]["sentence"];
                if sentence["heartbeat"] == true || sentence.is_null() {
                    return Ok(Update::Skip);
                }
                let index = sentence["sentence_id"].as_u64().ok_or(FORMAT)?;
                let part = text(&sentence["text"])?;
                if sentence["sentence_end"] == true {
                    self.finals.insert(index, part);
                    self.finals.values().cloned().collect::<String>()
                } else if self.finals.contains_key(&index) {
                    return Ok(Update::Skip);
                } else {
                    self.finals.values().cloned().collect::<String>() + &part
                }
            }
            "conversation.item.input_audio_transcription.partial" => {
                text(&msg["partial_transcript"])?
            }
            "task-finished" | "conversation.item.input_audio_transcription.completed" => {
                if !released {
                    return Err("语音服务提前结束");
                }
                let final_text = if event == "task-finished" {
                    self.finals.values().cloned().collect::<String>()
                } else {
                    text(&msg["transcript"])?
                };
                let trimmed = final_text.trim();
                if trimmed.is_empty() {
                    return Err("未识别到文字");
                }
                if trimmed.len() > MAX_TEXT {
                    return Err("识别结果过长");
                }
                return Ok(Update::Done(trimmed.into()));
            }
            "session.closed" => return Err(DISCONNECTED),
            _ => return Ok(Update::Skip),
        };
        if preview.len() > MAX_TEXT || self.finals.len() > 4096 {
            return Err("识别结果过长");
        }
        // Only the tail fits inside the capsule. Never send the entire growing
        // transcript across IPC on every interim update.
        let start = preview.char_indices().rev().nth(95).map_or(0, |(n, _)| n);
        Ok(Update::Preview(preview[start..].to_owned()))
    }
}

async fn read_json(socket: &mut Socket) -> Result<Value> {
    loop {
        match socket
            .next()
            .await
            .ok_or(DISCONNECTED)?
            .map_err(|_| DISCONNECTED)?
        {
            Message::Text(data) => return serde_json::from_str(&data).map_err(|_| FORMAT),
            Message::Binary(data) => return serde_json::from_slice(&data).map_err(|_| FORMAT),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err(DISCONNECTED),
        }
    }
}

async fn connect(endpoint: &str, key: &str, ali: bool) -> Result<Socket> {
    let mut req = endpoint
        .into_client_request()
        .map_err(|_| "识别服务地址无效")?;
    let (name, value) = if ali {
        ("Authorization", format!("Bearer {key}"))
    } else {
        ("X-Api-Key", key.into())
    };
    let mut header = HeaderValue::from_str(&value).map_err(|_| DENIED)?;
    header.set_sensitive(true);
    req.headers_mut().insert(name, header);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(1024 * 1024))
        .max_frame_size(Some(1024 * 1024));
    connect_async_with_config(req, Some(limits), true)
        .await
        .map(|(socket, _)| socket)
        .map_err(|err| match err {
            Error::Http(resp) => match resp.status().as_u16() {
                401 | 403 => DENIED,
                429 => "请求过于频繁",
                500..=599 => UNAVAILABLE,
                _ => "无法连接语音服务，请检查地域和业务空间",
            },
            _ => "无法连接语音服务",
        })
}

async fn begin(socket: &mut Socket, config: &VoiceConfig, id: &str) -> Result<()> {
    socket
        .send(json_msg(task_start(config, id)))
        .await
        .map_err(|_| DISCONNECTED)?;
    let msg = read_json(socket).await?;
    let ali = config.active_profile == Provider::Bailian;
    if event_name(&msg, ali, id)?
        == if ali {
            "task-started"
        } else {
            "session.created"
        }
    {
        Ok(())
    } else {
        Err(FORMAT)
    }
}

impl Transcriber {
    async fn open(&self, pool: &ConnectionPool, id: &str) -> Result<(Socket, String)> {
        let key = self.key.as_deref().ok_or(DENIED)?;
        let ali = self.config.active_profile == Provider::Bailian;
        let endpoint = match self.config.active_profile {
            Provider::Bailian => self
                .config
                .bailian
                .endpoint()
                .map_err(|_| "百炼业务空间 ID 无效")?,
            Provider::Doubao => DOUBAO.into(),
            _ => return Err("服务不支持流式识别"),
        };
        // A stale idle connection is safe to reopen only before sending any audio.
        let idle = if ali {
            pool.0.lock().await.take()
        } else {
            None
        };
        if let Some(mut idle) = idle
            && idle.endpoint == endpoint
            && idle.key == key
            && matches!(
                timeout(
                    Duration::from_secs(2),
                    begin(&mut idle.socket, &self.config, id)
                )
                .await,
                Ok(Ok(()))
            )
        {
            return Ok((idle.socket, endpoint));
        }
        let mut socket = connect(&endpoint, key, ali).await?;
        begin(&mut socket, &self.config, id).await?;
        Ok((socket, endpoint))
    }

    pub(super) async fn probe_stream(&self) -> Result<()> {
        let id = Uuid::new_v4().simple().to_string();
        let (mut socket, _) = self.open(&ConnectionPool::default(), &id).await?;
        let close = if self.config.active_profile == Provider::Bailian {
            finish_message(true, &id)
        } else {
            json_msg(json!({"type":"session.close","event_id":id}))
        };
        let _ = socket.send(close).await;
        Ok(())
    }

    /// This future owns the socket. Dropping it on cancel also discards any
    /// queued audio. Only the caller decides whether to replay a failed recording.
    pub async fn stream<F, Fut>(
        &self,
        pool: &ConnectionPool,
        mut frames: mpsc::Receiver<Vec<u8>>,
        previews: watch::Sender<String>,
        allowed: F,
    ) -> Result<String>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let id = Uuid::new_v4().simple().to_string();
        let ali = self.config.active_profile == Provider::Bailian;
        let (mut socket, endpoint) = timeout(
            Duration::from_secs(self.config.timeout_secs.into()),
            self.open(pool, &id),
        )
        .await
        .map_err(|_| "连接识别服务超时")??;
        let mut transcript = Transcript::default();
        let mut released = false;
        let mut bytes = 0usize;
        loop {
            tokio::select! {
                msg = read_json(&mut socket) => {
                    let msg = msg?;
                    let event = event_name(&msg,ali,&id)?;
                    match transcript.accept(event,&msg,released)? {
                        Update::Skip => (),
                        Update::Preview(text) => { previews.send_replace(text); },
                        Update::Done(text) => {
                            if ali {
                                pool.put(endpoint,self.key.clone().ok_or(DENIED)?,socket).await;
                            } else {
                                // Finishing the session must not delay insertion.
                                tokio::spawn(async move {
                                    let _ = timeout(Duration::from_secs(2),async {
                                        socket.send(json_msg(json!({"type":"session.close","event_id":Uuid::new_v4().to_string()}))).await.ok()?;
                                        while read_json(&mut socket).await.ok()?["type"] != "session.closed" {}
                                        socket.close(None).await.ok()
                                    }).await;
                                });
                            }
                            return Ok(text);
                        }
                    }
                }
                chunk = frames.recv(), if !released => {
                    allowed().await?;
                    if let Some(pcm) = chunk {
                        bytes += pcm.len();
                        socket.send(audio_message(ali,pcm)).await.map_err(|_| DISCONNECTED)?;
                    } else {
                        // Manual commit requires at least 300 ms, including silence.
                        if !ali && bytes < 9600 {
                            socket.send(audio_message(false,vec![0;9600 - bytes])).await.map_err(|_| DISCONNECTED)?;
                        }
                        socket.send(finish_message(ali,&id)).await.map_err(|_| DISCONNECTED)?;
                        released = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_types::voice::Delay;

    #[test]
    fn bailian_smoothing_preserves_each_models_preview_settings() {
        let mut cfg = VoiceConfig {
            active_profile: Provider::Bailian,
            ..Default::default()
        };
        for model in [QwenModel::Streaming, QwenModel::Message] {
            cfg.bailian.model = model;
            for enabled in [true, false] {
                cfg.bailian.smoothing = enabled;
                cfg.doubao_smoothing = !enabled;
                let start = task_start(&cfg, "task");
                let params = &start["payload"]["parameters"];
                assert_eq!(params["disfluency_removal_enabled"], enabled);
                assert_eq!(
                    params.get("intermediate_result_enabled"),
                    (model == QwenModel::Message).then_some(&Value::Bool(true))
                );
                assert!(start.get("extension").is_none());
            }
        }
    }

    #[test]
    fn doubao_smoothing_uses_the_session_create_request_extension() {
        let mut cfg = VoiceConfig {
            active_profile: Provider::Doubao,
            doubao_smoothing: true,
            ..Default::default()
        };
        let enabled = task_start(&cfg, "task");
        assert_eq!(enabled["extension"]["request"]["enable_ddc"], true);
        cfg.bailian.smoothing = true;
        cfg.doubao_smoothing = false;
        let disabled = task_start(&cfg, "task");
        assert!(disabled.get("extension").is_none());
        assert_eq!(disabled["session"], enabled["session"]);
    }

    #[test]
    fn streaming_contracts_for_mixed_language_pcm() {
        let mut cfg = VoiceConfig {
            active_profile: Provider::Bailian,
            ..Default::default()
        };
        let start = task_start(&cfg, "task");
        assert_eq!(start["header"]["task_id"], "task");
        assert_eq!(
            start["payload"]["model"],
            "qwen-audio-3.1-asr-flash-streaming"
        );
        let params = &start["payload"]["parameters"];
        assert_eq!(params["sample_rate"], 16000);
        assert!(params.get("language_hints").is_none());
        assert_eq!(params["disfluency_removal_enabled"], false);
        assert!(params.get("intermediate_result_enabled").is_none());
        cfg.bailian.model = QwenModel::Message;
        assert_eq!(
            task_start(&cfg, "task")["payload"]["parameters"]["intermediate_result_enabled"],
            true
        );
        let samples = vec![0, 1, 254, 255];
        assert_eq!(
            audio_message(true, samples.clone()).into_data().as_ref(),
            samples.as_slice()
        );
        cfg.active_profile = Provider::Doubao;
        cfg.doubao_delay = Delay::High;
        let start = task_start(&cfg, "task");
        let input = &start["session"]["audio"]["input"];
        assert_eq!(input["transcription"]["delay"], "high");
        assert_eq!(input.get("turn_detection"), Some(&Value::Null));
        let encoded: Value =
            serde_json::from_slice(&audio_message(false, samples.clone()).into_data()).unwrap();
        assert_eq!(
            STANDARD.decode(encoded["audio"].as_str().unwrap()).unwrap(),
            samples
        );
        assert!(
            finish_message(false, "task")
                .to_text()
                .unwrap()
                .contains("input_audio_buffer.commit")
        );
    }

    fn sentence(id: u64, text: &str, end: bool) -> Value {
        json!({"payload":{"output":{"sentence":{"sentence_id":id,"text":text,"sentence_end":end}}}})
    }

    #[test]
    fn qwen_revises_previews_and_finishes_once_after_release() {
        let mut t = Transcript::default();
        let event = "result-generated";
        assert!(
            matches!(t.accept(event,&sentence(0, "Card",false),false),Ok(Update::Preview(s)) if s=="Card")
        );
        assert!(matches!(
            t.accept(event, &sentence(0, "cargo test", true), false),
            Ok(Update::Preview(_))
        ));
        assert!(matches!(
            t.accept(event, &sentence(0, "stale", false), false),
            Ok(Update::Skip)
        ));
        assert!(
            matches!(t.accept(event,&sentence(1, "，现",false),false),Ok(Update::Preview(s)) if s=="cargo test，现")
        );
        assert!(t.accept("task-finished", &Value::Null, false).is_err());
        t.accept(event, &sentence(1, "，现在 CI", true), true)
            .unwrap();
        t.accept(event, &sentence(1, "，现在 CI 还是红的。", true), true)
            .unwrap();
        assert!(
            matches!(t.accept("task-finished",&Value::Null,true),Ok(Update::Done(s)) if s=="cargo test，现在 CI 还是红的。")
        );
    }

    #[test]
    fn no_draft_is_ever_a_final_result() {
        let mut t = Transcript::default();
        t.accept("result-generated", &sentence(0, "draft", false), false)
            .unwrap();
        assert!(t.accept("task-finished", &Value::Null, true).is_err());
        let partial = "conversation.item.input_audio_transcription.partial";
        let complete = "conversation.item.input_audio_transcription.completed";
        let draft = json!({"partial_transcript":"中".repeat(112)+"英"});
        assert!(
            matches!(t.accept(partial,&draft,false),Ok(Update::Preview(s)) if s.chars().count()==96 && s.ends_with('英'))
        );
        assert!(t.accept(complete, &draft, true).is_err());
        assert!(
            t.accept(complete, &json!({"transcript":"early"}), false)
                .is_err()
        );
        assert!(
            matches!(t.accept(complete,&json!({"transcript":" 定稿\nZeta "}),true),Ok(Update::Done(s)) if s=="定稿 Zeta")
        );
    }

    #[test]
    fn reject_cross_task_events_and_hide_remote_error_details() {
        let other = json!({"header":{"task_id":"old","event":"task-finished"}});
        assert_eq!(event_name(&other, true, "new"), Err(FORMAT));
        let err = json!({"type":"error","error":{"code":"AuthFailed","message":"private body"}});
        assert_eq!(event_name(&err, false, ""), Err(DENIED));
        assert_eq!(event_name(&Value::Null, true, "task"), Err(FORMAT));
    }
}
