mod audio;
pub use audio::*;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, StatusCode, multipart, redirect};
use serde_json::json;
use std::time::Duration;
use zeta_core::voice::{Provider, VoiceConfig};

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
            Provider::Openrouter => Some(
                std::env::var(&config.api_key_env)
                    .ok()
                    .filter(|key| !key.trim().is_empty())
                    .or_else(|| saved_key.filter(|key| !key.trim().is_empty()))
                    .ok_or("守护进程未配置 OpenRouter 密钥")?,
            ),
            Provider::Local => {
                builder = builder.no_proxy();
                None
            }
        };
        Ok(Self {
            client: builder.build().map_err(|_| "无法建立识别客户端")?,
            key,
            config: config.clone(),
        })
    }

    pub async fn transcribe(&self, wav: &[u8]) -> Result<String, &'static str> {
        let req = if let Some(key) = &self.key {
            self.client
                .post("https://openrouter.ai/api/v1/audio/transcriptions")
                .bearer_auth(key)
                .json(&cloud_body(&self.config.openrouter_model, wav))
        } else {
            let part = multipart::Part::bytes(wav.to_vec())
                .file_name("voice.wav")
                .mime_str("audio/wav")
                .map_err(|_| "音频格式错误")?;
            let form = multipart::Form::new()
                .part("file", part)
                .text("model", self.config.local_model.clone())
                .text("response_format", "json");
            self.client
                .post(self.config.local_endpoint().map_err(|_| "本机地址无效")?)
                .multipart(form)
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
