use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Openrouter,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hold,
    Toggle,
}

mod hotkey;
pub use hotkey::Hotkey;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub hotkey: Hotkey,
    pub mode: Mode,
    pub active_profile: Provider,
    pub max_duration_secs: u32,
    pub auto_commit: bool,
    pub openrouter_model: String,
    pub api_key_env: String,
    pub local_base_url: String,
    pub local_model: String,
    pub timeout_secs: u32,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: Hotkey::try_from("Ctrl+Alt+Space".to_owned()).expect("valid default hotkey"),
            mode: Mode::Hold,
            active_profile: Provider::Openrouter,
            max_duration_secs: 120,
            auto_commit: true,
            openrouter_model: "qwen/qwen-audio-3.1-asr-flash".into(),
            api_key_env: "OPENROUTER_API_KEY".into(),
            local_base_url: "http://127.0.0.1:8000/v1".into(),
            local_model: "Qwen/Qwen3-ASR-1.7B".into(),
            timeout_secs: 60,
        }
    }
}

impl VoiceConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (5..=300).contains(&self.max_duration_secs),
            "录音上限应为 5–300 秒"
        );
        ensure!(
            (5..=180).contains(&self.timeout_secs),
            "识别超时应为 5–180 秒"
        );
        ensure!(
            !self.local_model.trim().is_empty() && !self.openrouter_model.trim().is_empty(),
            "请填写语音模型名称"
        );
        ensure!(
            !self.api_key_env.is_empty()
                && self
                    .api_key_env
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "请填写密钥环境变量名"
        );
        self.local_endpoint()?;
        Ok(())
    }

    pub fn local_endpoint(&self) -> Result<Url> {
        let mut url = Url::parse(&self.local_base_url)?;
        let loopback = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            loopback
                && matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "本机语音服务仅允许回环 IP，例如 http://127.0.0.1:8000/v1"
        );
        url.set_path(&format!(
            "{}/audio/transcriptions",
            url.path().trim_end_matches('/')
        ));
        Ok(url)
    }
}

#[test]
fn offline_by_default_and_loopback_only() {
    let mut voice = toml::from_str::<crate::ZetaConfig>("").unwrap().voice;
    assert!(!voice.enabled);
    assert_eq!(
        voice.local_endpoint().unwrap().as_str(),
        "http://127.0.0.1:8000/v1/audio/transcriptions"
    );
    for bad in [
        "http://127.0.0.1.evil.org",
        "http://127.0.0.1@remote",
        "http://192.168.1.1",
        "file:///tmp",
    ] {
        voice.local_base_url = bad.into();
        assert!(voice.validate().is_err());
    }
}

#[test]
fn cloud_model_defaults_preserve_explicit_choices() {
    let cfg: crate::ZetaConfig = toml::from_str("[voice]\nenabled = true").unwrap();
    assert_eq!(cfg.voice.openrouter_model, "qwen/qwen-audio-3.1-asr-flash");
    let custom: VoiceConfig = toml::from_str("openrouter_model = 'custom/asr'").unwrap();
    assert_eq!(custom.openrouter_model, "custom/asr");
    assert_eq!(custom.local_model, "Qwen/Qwen3-ASR-1.7B");
}
