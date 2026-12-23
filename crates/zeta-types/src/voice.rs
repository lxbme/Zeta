use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
#[cfg(feature = "config")]
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Bailian,
    Doubao,
    Openrouter,
    #[serde(alias = "local")]
    Custom,
}

impl Provider {
    pub fn streaming(self) -> bool {
        matches!(self, Self::Bailian | Self::Doubao)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceKeys {
    pub bailian: Option<String>,
    pub doubao: Option<String>,
    pub openrouter: Option<String>,
    custom: Option<CustomKey>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CustomKey {
    endpoint: String,
    key: String,
}

impl std::fmt::Debug for VoiceKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoiceKeys([redacted])")
    }
}

#[cfg(feature = "config")]
impl VoiceKeys {
    pub fn is_empty(&self) -> bool {
        self.bailian.is_none()
            && self.doubao.is_none()
            && self.openrouter.is_none()
            && self.custom.is_none()
    }

    pub fn custom_key(&self, voice: &VoiceConfig) -> Option<&str> {
        let saved = self.custom.as_ref()?;
        (saved.endpoint == voice.custom_endpoint().ok()?.as_str()).then_some(&saved.key)
    }

    pub fn clear_stale_custom_key(&mut self, voice: &VoiceConfig) {
        if self.custom_key(voice).is_none() {
            self.custom = None;
        }
    }

    pub fn set(&mut self, voice: &VoiceConfig, provider: Provider, key: &str) -> Result<()> {
        let value = key.trim();
        ensure!(
            value.len() <= 4096 && value.bytes().all(|b| b.is_ascii_graphic()),
            "密钥格式无效"
        );
        let value = (!value.is_empty()).then(|| value.to_owned());
        let slot = match provider {
            Provider::Bailian => &mut self.bailian,
            Provider::Doubao => &mut self.doubao,
            Provider::Openrouter => &mut self.openrouter,
            Provider::Custom => {
                let endpoint = voice.custom_endpoint()?.to_string();
                self.custom = value.map(|key| CustomKey { endpoint, key });
                return Ok(());
            }
        };
        *slot = value;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Region {
    #[default]
    CnBeijing,
    #[serde(rename = "ap-southeast-1")]
    Singapore,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum QwenModel {
    #[default]
    #[serde(rename = "qwen-audio-3.1-asr-flash-streaming")]
    Streaming,
    #[serde(rename = "qwen-audio-3.1-asr-flash-message")]
    Message,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delay {
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bailian {
    pub workspace: String,
    pub region: Region,
    pub model: QwenModel,
    pub smoothing: bool,
}

impl Bailian {
    pub fn endpoint(&self) -> Result<String> {
        // Accept one DNS label only. Never allow a configurable host to receive the key.
        let id = self.workspace.as_str();
        ensure!(
            !id.is_empty()
                && id.len() <= 63
                && !id.starts_with('-')
                && !id.ends_with('-')
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "请填写有效的百炼业务空间 ID"
        );
        let region = match self.region {
            Region::CnBeijing => "cn-beijing",
            Region::Singapore => "ap-southeast-1",
        };
        Ok(format!(
            "wss://{id}.{region}.maas.aliyuncs.com/api-ws/v1/inference"
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hold,
    Toggle,
}

mod hotkey;
pub use crate::input::PhysicalKey;
pub use hotkey::Hotkey;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDevice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputDevices {
    pub devices: Vec<InputDevice>,
    pub default_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub hotkey: Hotkey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_device: Option<InputDevice>,
    pub mode: Mode,
    pub active_profile: Provider,
    pub bailian: Bailian,
    pub doubao_delay: Delay,
    pub doubao_smoothing: bool,
    pub max_duration_secs: u32,
    pub auto_commit: bool,
    pub openrouter_model: String,
    pub api_key_env: String,
    #[serde(alias = "local_base_url")]
    pub custom_base_url: String,
    #[serde(alias = "local_model")]
    pub custom_model: String,
    pub timeout_secs: u32,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: Hotkey::try_from("Ctrl+Alt+Space".to_owned()).expect("valid default hotkey"),
            input_device: None,
            mode: Mode::Hold,
            active_profile: Provider::Openrouter,
            bailian: Bailian::default(),
            doubao_delay: Delay::default(),
            doubao_smoothing: false,
            max_duration_secs: 120,
            auto_commit: true,
            openrouter_model: "qwen/qwen-audio-3.1-asr-flash".into(),
            api_key_env: "OPENROUTER_API_KEY".into(),
            custom_base_url: "http://127.0.0.1:8000/v1".into(),
            custom_model: "Qwen/Qwen3-ASR-1.7B".into(),
            timeout_secs: 60,
        }
    }
}

#[cfg(feature = "config")]
impl VoiceConfig {
    pub fn validate(&self) -> Result<()> {
        if self.active_profile == Provider::Bailian || !self.bailian.workspace.is_empty() {
            self.bailian.endpoint()?;
        }
        ensure!(
            (5..=300).contains(&self.max_duration_secs),
            "录音上限应为 5–300 秒"
        );
        ensure!(
            (5..=180).contains(&self.timeout_secs),
            "识别超时应为 5–180 秒"
        );
        ensure!(
            !self.custom_model.trim().is_empty() && !self.openrouter_model.trim().is_empty(),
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
        self.custom_endpoint()?;
        Ok(())
    }

    pub fn is_local(&self) -> bool {
        self.active_profile == Provider::Custom
            && self.custom_endpoint().is_ok_and(|url| Self::loopback(&url))
    }

    fn loopback(url: &Url) -> bool {
        match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        }
    }

    pub fn custom_endpoint(&self) -> Result<Url> {
        let mut url = Url::parse(&self.custom_base_url)
            .map_err(|_| anyhow::anyhow!("请填写有效的服务地址"))?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "服务地址不能包含账号、密码、查询参数或片段"
        );
        ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && Self::loopback(&url)),
            "远端服务需要 HTTPS，HTTP 仅限本机回环地址"
        );
        let path = url.path().trim_end_matches('/');
        let path = path.strip_suffix("/audio/transcriptions").unwrap_or(path);
        url.set_path(&format!("{path}/audio/transcriptions"));
        Ok(url)
    }
}

#[cfg(feature = "config")]
#[test]
fn offline_by_default_and_plain_http_is_loopback_only() {
    let mut voice = toml::from_str::<crate::ZetaConfig>("").unwrap().voice;
    assert!(!voice.enabled);
    assert_eq!(
        voice.custom_endpoint().unwrap().as_str(),
        "http://127.0.0.1:8000/v1/audio/transcriptions"
    );
    for bad in [
        "http://127.0.0.1.evil.org",
        "http://127.0.0.1@remote",
        "http://192.168.1.1",
        "file:///tmp",
        "https://user:password@example.com",
        "https://example.com/v1?token=unsafe",
        "https://example.com/v1#other",
    ] {
        voice.custom_base_url = bad.into();
        assert!(voice.validate().is_err());
    }
}

#[cfg(feature = "config")]
#[test]
fn legacy_local_and_custom_destinations_keep_keys_separate() {
    let mut voice: VoiceConfig = toml::from_str(
        "active_profile='local'\nlocal_base_url='http://127.0.0.1:8080/v1'\nlocal_model='my-model'",
    )
    .unwrap();
    assert!(voice.is_local());
    assert_eq!(voice.custom_model, "my-model");
    for host in ["[::1]", "localhost", "127.1.2.3"] {
        voice.custom_base_url = format!("http://{host}:8080/v1");
        assert!(voice.is_local());
    }
    let mut keys = VoiceKeys::default();
    voice.custom_base_url = "https://speech.example.com/v1/".into();
    assert!(!voice.is_local());
    keys.set(&voice, Provider::Custom, "secret").unwrap();
    voice.custom_base_url.push_str("audio/transcriptions");
    assert_eq!(keys.custom_key(&voice), Some("secret"));
    assert!(!format!("{keys:?}").contains("secret"));
    for other in [
        "https://speech.example.com/v2",
        "https://other.example.com/v1",
        "http://127.0.0.1:8000/v1",
    ] {
        voice.custom_base_url = other.into();
        assert!(keys.custom_key(&voice).is_none());
    }
    keys.clear_stale_custom_key(&voice);
    assert!(keys.is_empty());
}

#[cfg(feature = "config")]
#[test]
fn bailian_only_accepts_workspace_ids() {
    let mut voice = VoiceConfig {
        active_profile: Provider::Bailian,
        ..Default::default()
    };
    for bad in [
        "", "a.test", "a@evil", "a/b", "a:443", "a?", "-a", "a-", "a\n",
    ] {
        voice.bailian.workspace = bad.into();
        assert!(voice.validate().is_err());
    }
    voice.bailian.workspace = "workspace-123".into();
    voice.bailian.region = Region::Singapore;
    assert_eq!(
        voice.bailian.endpoint().unwrap(),
        "wss://workspace-123.ap-southeast-1.maas.aliyuncs.com/api-ws/v1/inference"
    );
}

#[cfg(feature = "config")]
#[test]
fn provider_smoothing_defaults_off_and_round_trips_independently() {
    let old: VoiceConfig =
        toml::from_str("doubao_delay = 'high'\n[bailian]\nworkspace = 'example'").unwrap();
    let json = serde_json::to_value(&old).unwrap();
    assert_eq!(json["bailian"]["smoothing"], false);
    assert_eq!(json["doubao_smoothing"], false);

    for (bailian, doubao) in [(true, false), (false, true), (true, true)] {
        let mut edited = json.clone();
        edited["bailian"]["smoothing"] = bailian.into();
        edited["doubao_smoothing"] = doubao.into();
        let config: VoiceConfig = serde_json::from_value(edited.clone()).unwrap();
        let saved = toml::to_string(&config).unwrap();
        let loaded: VoiceConfig = toml::from_str(&saved).unwrap();
        assert_eq!(serde_json::to_value(loaded).unwrap(), edited);
    }
}

#[cfg(feature = "config")]
#[test]
fn cloud_model_defaults_preserve_explicit_choices() {
    let cfg: crate::ZetaConfig = toml::from_str("[voice]\nenabled = true").unwrap();
    assert_eq!(cfg.voice.openrouter_model, "qwen/qwen-audio-3.1-asr-flash");
    let custom: VoiceConfig = toml::from_str("openrouter_model = 'custom/asr'").unwrap();
    assert_eq!(custom.openrouter_model, "custom/asr");
    assert_eq!(custom.custom_model, "Qwen/Qwen3-ASR-1.7B");
}

#[cfg(feature = "config")]
#[test]
fn input_device_defaults_to_system_and_survives_provider_changes_and_restart() {
    let legacy: VoiceConfig = toml::from_str("enabled = true").unwrap();
    let mut json = serde_json::to_value(legacy).unwrap();
    assert!(json["input_device"].is_null());
    let mic = serde_json::json!({"id":"usb.external", "label":"桌面麦克风"});
    json["input_device"] = mic.clone();
    let mut config: VoiceConfig = serde_json::from_value(json).unwrap();
    config.active_profile = Provider::Custom;
    let saved = toml::to_string(&config).unwrap();
    let loaded: VoiceConfig = toml::from_str(&saved).unwrap();
    let mut edited = serde_json::to_value(loaded).unwrap();
    assert_eq!(edited["input_device"], mic);
    edited["input_device"] = serde_json::Value::Null;
    let cleared: VoiceConfig = serde_json::from_value(edited).unwrap();
    assert!(!toml::to_string(&cleared).unwrap().contains("input_device"));
}
