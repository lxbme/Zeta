mod audio;
mod streaming;
pub use audio::*;
pub use streaming::ConnectionPool;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, StatusCode, multipart, redirect};
use serde_json::json;
use std::time::Duration;
use zeta_types::voice::{Provider, VoiceConfig};

pub struct Transcriber {
    client: Client,
    key: Option<String>,
    config: VoiceConfig,
}

fn cloud_body(model: &str, audio: &[u8]) -> serde_json::Value {
    json!({"model":model, "input_audio":{"data":STANDARD.encode(audio),"format":"wav"}})
}

impl Transcriber {
    pub fn new(config: &VoiceConfig, saved_key: Option<String>) -> Result<Self, &'static str> {
        config.validate().map_err(|_| "请检查语音输入设置")?;
        let mut builder = Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.into()))
            .redirect(redirect::Policy::none());
        let key = match config.active_profile {
            Provider::Custom => {
                if config.is_local() {
                    builder = builder
                        .no_proxy()
                        .resolve("localhost", ([127, 0, 0, 1], 0).into());
                }
                saved_key
            }
            provider => {
                let (env, missing) = match provider {
                    Provider::Bailian => ("DASHSCOPE_API_KEY", "请配置阿里云百炼密钥"),
                    Provider::Doubao => ("DOUBAO_ASR_API_KEY", "请配置豆包语音密钥"),
                    _ => (config.api_key_env.as_str(), "请配置 OpenRouter 密钥"),
                };
                Some(
                    saved_key
                        .or_else(|| std::env::var(env).ok())
                        .filter(|key| !key.trim().is_empty())
                        .ok_or(missing)?,
                )
            }
        };
        Ok(Self {
            client: builder.build().map_err(|_| "无法建立识别客户端")?,
            key,
            config: config.clone(),
        })
    }

    pub async fn transcribe(&self, wav: &[u8]) -> Result<String, &'static str> {
        if self.config.active_profile.streaming() {
            return Err("流式识别需要 PCM 音频");
        }
        let req = if self.config.active_profile == Provider::Openrouter {
            self.client
                .post("https://openrouter.ai/api/v1/audio/transcriptions")
                .json(&cloud_body(&self.config.openrouter_model, wav))
        } else {
            let part = multipart::Part::bytes(wav.to_vec())
                .file_name("voice.wav")
                .mime_str("audio/wav")
                .map_err(|_| "音频格式错误")?;
            let form = multipart::Form::new()
                .part("file", part)
                .text("model", self.config.custom_model.clone())
                .text("response_format", "json");
            self.client
                .post(self.config.custom_endpoint().map_err(|_| "服务地址无效")?)
                .multipart(form)
        };
        let req = match &self.key {
            Some(key) => req.bearer_auth(key),
            None => req,
        };
        let mut response = req.send().await.map_err(|e| {
            if e.is_timeout() {
                "识别超时"
            } else {
                "无法连接识别服务"
            }
        })?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err("识别服务鉴权失败"),
            StatusCode::TOO_MANY_REQUESTS => return Err("请求过于频繁"),
            s if s.is_server_error() => return Err(UNAVAILABLE),
            _ => return Err("识别请求被拒绝，请检查模型与地址"),
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "接收识别结果失败")? {
            if data.len() + chunk.len() > 256 * 1024 {
                return Err("识别结果过长");
            }
            data.extend_from_slice(&chunk);
        }
        parse(&data)
    }

    /// Connection checks never record or upload microphone audio.
    pub async fn probe(&self) -> Result<&'static str, &'static str> {
        if self.config.active_profile.streaming() {
            self.probe_stream().await?;
            return Ok("识别服务已连接");
        }
        let custom = self.config.active_profile == Provider::Custom;
        let req = if custom {
            let url = self.config.custom_endpoint().map_err(|_| "服务地址无效")?;
            let probe = self.client.request(reqwest::Method::OPTIONS, url);
            match &self.key {
                Some(key) => probe.bearer_auth(key),
                None => probe,
            }
        } else {
            self.client
                .get("https://openrouter.ai/api/v1/key")
                .bearer_auth(self.key.as_deref().ok_or("请配置 OpenRouter 密钥")?)
        };
        let status = req.send().await.map_err(|_| "无法连接识别服务")?.status();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err("识别服务鉴权失败"),
            StatusCode::METHOD_NOT_ALLOWED if custom => Ok("服务可达"),
            s if s.is_success() => Ok(if custom {
                "服务可达"
            } else {
                "密钥验证通过"
            }),
            _ => Err("识别服务未就绪"),
        }
    }
}

pub const UNAVAILABLE: &str = "识别服务暂不可用";

fn parse(data: &[u8]) -> Result<String, &'static str> {
    let json: serde_json::Value = serde_json::from_slice(data).map_err(|_| "识别结果格式错误")?;
    let text = json["text"]
        .as_str()
        .unwrap_or("")
        .replace(char::is_control, " ");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("未识别到文字");
    }
    Ok(trimmed.into())
}

#[test]
fn cloud_contract_and_plain_text() {
    assert_eq!(
        cloud_body("model", b"wav"),
        json!({"model":"model","input_audio":{"format":"wav","data":"d2F2"}})
    );
    assert_eq!(parse(br#"{"text":" a\nb\t "}"#).unwrap(), "a b");
    assert!(parse(br#"{"text":" "}"#).is_err());
    assert!(parse(br#"{"error":"bad"}"#).is_err());
}

#[tokio::test]
async fn authenticated_custom_transcription_uses_multipart_and_never_follows_redirects() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = VoiceConfig {
        active_profile: Provider::Custom,
        custom_base_url: format!(
            "http://localhost:{}/api/audio/transcriptions",
            address.port()
        ),
        ..Default::default()
    };
    let client = Transcriber::new(&config, Some("custom-test-key".into())).unwrap();
    let server = async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut conn = BufReader::new(conn);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(conn.read_line(&mut headers).await.unwrap() > 0);
        }
        assert!(headers.starts_with("POST /api/audio/transcriptions "));
        let lower = headers.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer custom-test-key\r\n"));
        assert!(lower.contains("content-type: multipart/form-data"));
        let len = lower
            .lines()
            .find_map(|h| h.strip_prefix("content-length: "))
            .unwrap();
        let mut body = vec![0; len.parse().unwrap()];
        conn.read_exact(&mut body).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("test-audio"));
        let redirect = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        conn.write_all(redirect.as_bytes()).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(client.transcribe(b"test-audio"), server)
    })
    .await
    .unwrap();
    assert_eq!(result, Err("识别请求被拒绝，请检查模型与地址"));
}
