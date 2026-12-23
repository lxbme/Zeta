//! Control Center API. Commands validate their own reply variant at this
//! boundary, before any data is passed to the webview.
use serde::Serialize;
use std::{path::PathBuf, time::Duration};
pub use zeta_protocol::{
    AssetStatusDto, ConfigSummary, DoctorReport, LlmProfileUpsert, LocalBackendMode,
    MemoryEntryDto, ModelsOverviewDto, PersonalCommand, PersonalReply, ProfileProbeResult,
    RuntimeBackend, RuntimeConfigPatch, VoiceKeyEdit,
};
use zeta_protocol::{DaemonRequest, DaemonResponse, ipc::sync_roundtrip};
use zeta_types::{DownloadMirror, ThemeConfig};

// Preserve the v1 "op" fields used by existing webviews. Only responses
// checked below can be serialized through these wrappers.
#[derive(Serialize)]
#[serde(transparent)]
pub struct Status(DaemonResponse);
#[derive(Serialize)]
#[serde(transparent)]
pub struct Reloaded(DaemonResponse);

pub struct ControlClient {
    endpoint: PathBuf,
}

impl ControlClient {
    pub fn new(endpoint: PathBuf) -> Self {
        Self { endpoint }
    }

    fn call(&self, request: DaemonRequest) -> Result<DaemonResponse, String> {
        let response = sync_roundtrip(
            &self.endpoint,
            &request,
            Some(Duration::from_secs(6)),
            Some(Duration::from_secs(3)),
        )
        .map_err(|e| format!("无法连接 zeta-daemon ({}): {e}", self.endpoint.display()))?;
        match response {
            DaemonResponse::Error { message } => Err(message),
            other => Ok(other),
        }
    }

    #[cfg(feature = "tray")]
    pub fn apply_tray(&self, action: crate::tray::TrayAction) -> Result<(), String> {
        self.call(action.into()).map(|_| ())
    }

    pub fn get_status(&self) -> Result<Status, String> {
        match self.call(DaemonRequest::Status)? {
            status @ DaemonResponse::Status { .. } => Ok(Status(status)),
            _ => Err("服务状态响应无效".into()),
        }
    }

    pub fn get_stats(&self) -> Result<zeta_types::StatsSnapshot, String> {
        match self.call(DaemonRequest::GetStats)? {
            DaemonResponse::Stats { stats } => Ok(stats),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn reset_stats(&self) -> Result<(), String> {
        match self.call(DaemonRequest::ResetStats)? {
            DaemonResponse::Ok { .. } => Ok(()),
            _ => Err("重置统计响应无效".into()),
        }
    }

    pub fn get_doctor(&self) -> Result<DoctorReport, String> {
        match self.call(DaemonRequest::Doctor)? {
            DaemonResponse::Doctor { report } => Ok(report),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn reload_config(&self) -> Result<Reloaded, String> {
        match self.call(DaemonRequest::ReloadConfig)? {
            reloaded @ DaemonResponse::Reloaded { .. } => Ok(Reloaded(reloaded)),
            _ => Err("配置重载响应无效".into()),
        }
    }

    pub fn get_config(&self) -> Result<ConfigSummary, String> {
        match self.call(DaemonRequest::GetConfig)? {
            DaemonResponse::Config { config } => Ok(config),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn update_runtime_config(
        &self,
        patch: RuntimeConfigPatch,
        persist: bool,
    ) -> Result<ConfigSummary, String> {
        match self.call(DaemonRequest::UpdateRuntimeConfig { patch, persist })? {
            DaemonResponse::Config { config } => Ok(config),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn get_models(&self) -> Result<ModelsOverviewDto, String> {
        match self.call(DaemonRequest::GetModels)? {
            DaemonResponse::Models { overview } => Ok(overview),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn download_model(
        &self,
        model_id: String,
        mirror: Option<DownloadMirror>,
    ) -> Result<String, String> {
        match self.call(DaemonRequest::DownloadModel { model_id, mirror })? {
            DaemonResponse::DownloadStarted { url, .. } => Ok(url),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn select_local_backend(
        &self,
        mode: LocalBackendMode,
        model_id: Option<String>,
        ollama_profile: Option<String>,
        persist: bool,
    ) -> Result<ModelsOverviewDto, String> {
        match self.call(DaemonRequest::SelectLocalBackend {
            mode,
            model_id,
            ollama_profile,
            persist,
        })? {
            DaemonResponse::Models { overview } => Ok(overview),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn upsert_llm_profile(
        &self,
        profile: LlmProfileUpsert,
        persist: bool,
    ) -> Result<ModelsOverviewDto, String> {
        match self.call(DaemonRequest::UpsertLlmProfile { profile, persist })? {
            DaemonResponse::Models { overview } => Ok(overview),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn delete_llm_profile(
        &self,
        name: String,
        persist: bool,
    ) -> Result<ModelsOverviewDto, String> {
        match self.call(DaemonRequest::DeleteLlmProfile { name, persist })? {
            DaemonResponse::Models { overview } => Ok(overview),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn list_voice_inputs(&self) -> Result<zeta_types::voice::InputDevices, String> {
        match self.call(DaemonRequest::ListVoiceInputs)? {
            DaemonResponse::VoiceInputs { inputs } => Ok(inputs),
            _ => Err("输入设备响应无效".into()),
        }
    }

    pub fn probe_voice(
        &self,
        config: zeta_types::voice::VoiceConfig,
        key: Option<VoiceKeyEdit>,
    ) -> Result<ProfileProbeResult, String> {
        match self.call(DaemonRequest::ProbeVoice { config, key })? {
            DaemonResponse::ProfileProbe { result } => Ok(result),
            _ => Err("语音服务响应无效".into()),
        }
    }

    pub fn probe_llm_profile(&self, name: String) -> Result<ProfileProbeResult, String> {
        match self.call(DaemonRequest::ProbeLlmProfile { name })? {
            DaemonResponse::ProfileProbe { result } => Ok(result),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn get_theme(&self) -> Result<ThemeConfig, String> {
        match self.call(DaemonRequest::GetTheme)? {
            DaemonResponse::Theme { theme, .. } => Ok(theme),
            _ => Err("主题响应无效".into()),
        }
    }

    pub fn update_theme(&self, theme: ThemeConfig, persist: bool) -> Result<ThemeConfig, String> {
        match self.call(DaemonRequest::UpdateTheme { theme, persist })? {
            DaemonResponse::Theme { theme, .. } => Ok(theme),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn personal(&self, command: PersonalCommand) -> Result<PersonalReply, String> {
        match self.call(DaemonRequest::Personal { command })? {
            DaemonResponse::Personal(reply) => Ok(reply),
            _ => Err("个人词库响应无效".into()),
        }
    }

    pub fn list_memory(&self, limit: usize) -> Result<Vec<MemoryEntryDto>, String> {
        match self.call(DaemonRequest::ListMemory { limit })? {
            DaemonResponse::MemoryList { entries } => Ok(entries),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn forget_memory(&self, raw: String) -> Result<usize, String> {
        match self.call(DaemonRequest::ForgetMemory { raw })? {
            DaemonResponse::MemoryModified { deleted } => Ok(deleted),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn clear_memory(&self) -> Result<usize, String> {
        match self.call(DaemonRequest::ClearMemory)? {
            DaemonResponse::MemoryModified { deleted } => Ok(deleted),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn get_user_words(&self) -> Result<(String, String), String> {
        match self.call(DaemonRequest::GetUserWords)? {
            DaemonResponse::UserWords { path, content } => Ok((path, content)),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn save_user_words(&self, content: String) -> Result<(String, String), String> {
        match self.call(DaemonRequest::SaveUserWords { content })? {
            DaemonResponse::UserWords { path, content } => Ok((path, content)),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn get_assets(&self) -> Result<AssetStatusDto, String> {
        match self.call(DaemonRequest::GetAssets)? {
            DaemonResponse::Assets { status } => Ok(status),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn install_rime_dict(
        &self,
        include_wanxiang: bool,
        mirror: Option<DownloadMirror>,
    ) -> Result<String, String> {
        match self.call(DaemonRequest::InstallRimeDict {
            include_wanxiang,
            mirror,
        })? {
            DaemonResponse::AssetTaskStarted { detail, .. } => Ok(detail),
            _ => Err("服务响应类型无效".into()),
        }
    }

    pub fn install_llama_runtime(&self, backend: Option<RuntimeBackend>) -> Result<String, String> {
        match self.call(DaemonRequest::InstallLlamaRuntime { backend })? {
            DaemonResponse::AssetTaskStarted { detail, .. } => Ok(detail),
            _ => Err("服务响应类型无效".into()),
        }
    }
}
