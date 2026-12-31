mod manual;
mod personal;
mod voice;
mod pinyin;
mod platform;
mod sidecar;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use clap::Parser;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, RwLock, mpsc};
use tokio::task::AbortHandle;
use zeta_core::{
    EngineAction, EnglishLexicon, KeyEvent, LlmProfile, LlmStrategy, MemoryStore,
    PinyinEngine, SemanticApplyMode, TabPickerLayout, TelemetryStore, ThemeConfig,
    WindowInfo,
    ZetaConfig, ZetaEngine, builtin_model_catalog,
    find_llama_server_bin, keysym,
};
use zeta_llm::{LlmClient, LlmError};
use zeta_protocol::ipc::{AsyncIpcListener, AsyncIpcStream};
use zeta_protocol::{
    AssetInstallKind, CheckSeverity, ConfigSummary, DaemonRequest, DaemonResponse, DoctorCheck,
    DoctorReport, LlmProfileDto, LlmProfileUpsert, LocalBackendMode, MemoryEntryDto,
    ModelStatusDto, ModelsOverviewDto, PROTOCOL_VERSION, ProfileProbeResult, RuntimeBackend,
    RuntimeConfigPatch,
};

use zeta_assets::ManagedAssetInstaller;
use crate::sidecar::ManagedLlamaSidecar;
use zeta_platform::{Microphone, WindowTracker};
use platform::detect_window_tracker;

const SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ACTIVE_SESSIONS: usize = 64;

#[derive(Parser, Debug)]
#[command(name = "zeta-daemon", about = "Zeta LLM bilingual IME daemon")]
struct Args {
    /// Optional path to config.toml
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Override Unix socket path
    #[arg(short, long)]
    socket: Option<PathBuf>,
    /// Use built-in mock pinyin engine instead of librime
    #[arg(long)]
    mock_pinyin: bool,
    #[cfg(feature = "rime")]
    #[arg(long, hide = true)]
    deploy_rime: Option<PathBuf>,
}

// On a local model, start earlier if a long composition has slowed down.
// Rapid bursts and cloud profiles retain the user's normal request rate.
fn typing_debounce(ms: u64, gap: Duration, cloud: bool, typo: bool) -> Duration {
    let configured = Duration::from_millis(ms);
    if !cloud && typo && gap >= configured {
        configured.min(Duration::from_millis(35))
    } else {
        configured
    }
}

struct SessionEntry {
    engine: ZetaEngine,
    manual: manual::ManualReceipts,
    collection: Option<personal::Offer>,
    personal_view: Option<Arc<zeta_personal::LearningView>>,
    pending_llm: Option<AbortHandle>,
    pending_semantic: Option<AbortHandle>,
    async_update: Option<DaemonResponse>,
    push_tx: Option<mpsc::UnboundedSender<DaemonResponse>>,
    last_active: Instant,
    last_key: Instant,
}

impl SessionEntry {
    fn emit_async(&mut self, resp: DaemonResponse) {
        if let Some(ref tx) = self.push_tx {
            if tx.send(resp.clone()).is_ok() {
                return;
            }
            self.push_tx = None;
        }
        self.async_update = Some(resp);
    }
}

struct RuntimeBundle {
    config: ZetaConfig,
    lexicon: Arc<EnglishLexicon>,
    llm: Arc<LlmClient>,
    reload_count: u64,
    last_reload_error: Option<String>,
}

struct DaemonState {
    voice_pool: zeta_asr::ConnectionPool,
    config_path: Option<PathBuf>,
    runtime: RwLock<RuntimeBundle>,
    pinyin: Arc<pinyin::LivePinyin>,
    config_changes: Mutex<()>,
    memory: Arc<MemoryStore>,
    personal: Option<personal::Personal>,
    telemetry: Arc<TelemetryStore>,
    sidecar: Arc<ManagedLlamaSidecar>,
    assets: Arc<ManagedAssetInstaller>,
    window_tracker: Arc<dyn WindowTracker>,
    active_window: Arc<RwLock<WindowInfo>>,
    tab_picker_grid: std::sync::atomic::AtomicBool,
    sessions: Mutex<HashMap<String, SessionEntry>>,
}

impl DaemonState {
    fn create_session_entry(&self, cfg: &ZetaConfig, lex: &Arc<EnglishLexicon>) -> SessionEntry {
        let mut engine = ZetaEngine::new_with_lexicon(
            cfg.clone(),
            self.pinyin.clone(),
            lex.clone(),
            self.memory.clone(),
        );
        engine.set_tab_picker_grid(
            self.tab_picker_grid
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        SessionEntry {
            engine,
            manual: Default::default(),
            collection: None,
            personal_view: None,
            pending_llm: None,
            pending_semantic: None,
            async_update: None,
            push_tx: None,
            last_active: Instant::now(),
            last_key: Instant::now(),
        }
    }

    async fn config_summary(&self) -> ConfigSummary {
        let rt = self.runtime.read().await;
        ConfigSummary {
            voice: rt.config.voice.clone(),
            voice_credentials: voice::credentials(&rt.config),
            config_path: self
                .config_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            input_mode: rt.config.general.input_mode,
            rime_schema: rt.config.general.rime_schema.clone(),
            llm_active_profile: rt.config.llm.active_profile.clone(),
            semantic_enabled: rt.config.llm.semantic_verifier.enabled,
            semantic_profile: rt.config.llm.semantic_verifier.profile.clone(),
            semantic_apply_mode: rt.config.llm.semantic_verifier.apply_mode,
            semantic_idle_ms: rt.config.llm.semantic_verifier.idle_ms,
            daily_max_requests: rt.config.llm.semantic_verifier.daily_max_requests,
            daily_max_cost_usd: rt.config.llm.semantic_verifier.daily_max_cost_usd,
            onboarding_completed: rt.config.general.onboarding_completed,
            last_reload_error: rt.last_reload_error.clone(),
            reload_count: rt.reload_count,
        }
    }

    async fn resolve_window(
        &self,
        provided_class: &str,
        provided_title: &str,
    ) -> WindowInfo {
        let tracked = self.active_window.read().await;
        let app_class = if !provided_class.is_empty() {
            provided_class.to_string()
        } else {
            tracked.app_class.clone()
        };
        let app_title = if !provided_title.is_empty() {
            provided_title.to_string()
        } else if app_class.eq_ignore_ascii_case(&tracked.app_class) {
            tracked.app_title.clone()
        } else {
            // A stale document title can reclassify a terminal as a text editor.
            String::new()
        };
        WindowInfo {
            app_class,
            app_title,
        }
    }

    async fn build_llm_client(&self, cfg: &ZetaConfig) -> Arc<LlmClient> {
        let mut llm_cfg = cfg.llm.clone();
        let use_managed = llm_cfg.active_profile == "managed_local";
        if let Some(sidecar_prof) = self
            .sidecar
            .sync_with_config(use_managed, &llm_cfg.managed_local)
            .await
        {
            llm_cfg
                .profiles
                .insert("managed_local".to_string(), sidecar_prof);
        }
        Arc::new(LlmClient::new(llm_cfg))
    }

    // A download can finish after the user changes profiles. Re-read the live
    // config before starting a server, without resetting input sessions.
    async fn refresh_managed_model(self: Arc<Self>) {
        let _change = self.config_changes.lock().await;
        let config = self.runtime.read().await.config.clone();
        if config.llm.active_profile == "managed_local" {
            let llm = self.build_llm_client(&config).await;
            self.runtime.write().await.llm = llm;
        }
    }

    async fn models_overview(&self) -> ModelsOverviewDto {
        let cfg = self.runtime.read().await.config.clone();
        let ml = &cfg.llm.managed_local;
        let bin = find_llama_server_bin(ml);
        let (sidecar_state, sidecar_port, sidecar_error) = self.sidecar.status().await;
        let active_download = self.sidecar.active_download().await;

        let system_ram_gb = platform::detect_system_ram_gb();
        let mut catalog = builtin_model_catalog();
        if system_ram_gb > 0 && catalog.iter().any(|m| m.recommended && m.min_ram_gb > system_ram_gb) {
            for entry in &mut catalog {
                entry.recommended = false;
            }
            if let Some(entry) = catalog.iter_mut().find(|m| m.min_ram_gb <= system_ram_gb) {
                entry.recommended = true;
            }
        }
        let models = catalog
            .into_iter()
            .map(|entry| {
                let p = zeta_core::models::catalog_model_path(&entry);
                let meta = std::fs::metadata(&p).ok();
                let installed = meta.as_ref().is_some_and(|m| m.len() > 1_000_000);
                let file_size_bytes = meta.map(|m| m.len()).unwrap_or(0);
                let active = cfg.llm.active_profile == "managed_local" && ml.model_id == entry.id;
                ModelStatusDto {
                    entry,
                    installed,
                    local_path: p.display().to_string(),
                    file_size_bytes,
                    active,
                }
            })
            .collect();

        let mut available_profiles: Vec<String> = cfg.llm.profiles.keys().cloned().collect();
        available_profiles.sort();

        let profiles: Vec<LlmProfileDto> = available_profiles
            .iter()
            .filter_map(|name| {
                let p = cfg.llm.profiles.get(name)?;
                let has_api_key = p.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
                let api_key_masked = p
                    .api_key
                    .as_deref()
                    .filter(|k| !k.trim().is_empty())
                    .map(mask_api_key);
                let api_key_env = p
                    .api_key_env
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let api_key_env_present = api_key_env
                    .as_deref()
                    .is_some_and(|env_name| std::env::var(env_name).is_ok_and(|v| !v.is_empty()));
                Some(LlmProfileDto {
                    name: name.clone(),
                    kind: p.kind,
                    base_url: p.base_url.clone(),
                    model: p.model.clone(),
                    has_api_key,
                    api_key_masked,
                    api_key_env,
                    api_key_env_present,
                    is_local: p.is_local,
                    timeout_ms: p.timeout_ms,
                })
            })
            .collect();

        let sv = &cfg.llm.semantic_verifier;
        ModelsOverviewDto {
            active_profile: cfg.llm.active_profile.clone(),
            system_ram_gb,
            mirror: ml.mirror,
            server_bin_found: bin.is_some(),
            server_bin_path: bin.map(|p| p.display().to_string()),
            sidecar_state,
            sidecar_port,
            sidecar_error,
            idle_sleep_secs: ml.idle_sleep_secs,
            models,
            active_download,
            available_profiles,
            profiles,
            semantic_enabled: sv.enabled,
            semantic_profile: sv.profile.clone(),
            semantic_apply_mode: sv.apply_mode,
            semantic_idle_ms: sv.idle_ms,
            daily_max_requests: sv.daily_max_requests,
            daily_max_cost_usd: sv.daily_max_cost_usd,
        }
    }

    async fn upsert_llm_profile(
        &self,
        upsert: LlmProfileUpsert,
        persist: bool,
    ) -> Result<ModelsOverviewDto> {
        let name = upsert.name.trim().to_string();
        if name.is_empty() {
            anyhow::bail!("节点名称不能为空");
        }
        if name == "disabled" || name == "managed_local" {
            anyhow::bail!("'{name}' 为系统保留名称，请使用其他节点名称");
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            anyhow::bail!("节点名称仅支持英文字母、数字、下划线(_)、连字符(-)与点(.)");
        }
        let base_url = upsert.base_url.trim().trim_end_matches('/').to_string();
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            anyhow::bail!("Endpoint 必须以 http:// 或 https:// 开头");
        }
        let model = upsert.model.trim().to_string();
        if model.is_empty() {
            anyhow::bail!("模型名称 (model) 不能为空");
        }

        let _change = self.config_changes.lock().await;
        let mut next_cfg = self.runtime.read().await.config.clone();
        let existing_key = next_cfg
            .llm
            .profiles
            .get(&name)
            .and_then(|p| p.api_key.clone());

        let api_key = match upsert.api_key {
            None => existing_key,
            Some(ref k) if k.trim().is_empty() => None,
            Some(k) => Some(k.trim().to_string()),
        };
        let api_key_env = upsert
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let timeout_ms = upsert.timeout_ms.clamp(100, 30_000);
        next_cfg.llm.profiles.insert(
            name,
            LlmProfile {
                kind: upsert.kind,
                base_url,
                model,
                api_key,
                api_key_env,
                is_local: upsert.is_local,
                timeout_ms,
            },
        );

        next_cfg.validate()?;
        if persist {
            let target = self
                .config_path
                .clone()
                .or_else(ZetaConfig::default_config_path)
                .ok_or_else(|| anyhow::anyhow!("cannot determine config.toml path"))?;
            next_cfg.save_to(&target)?;
        }
        let new_lex = Arc::new(EnglishLexicon::from_config(&next_cfg));
        let new_llm = self.build_llm_client(&next_cfg).await;
        {
            let mut rt = self.runtime.write().await;
            rt.config = next_cfg.clone();
            rt.lexicon = new_lex.clone();
            rt.llm = new_llm;
            rt.reload_count += 1;
            rt.last_reload_error = None;
        }
        self.propagate_hot_reload(&next_cfg, &new_lex).await;
        Ok(self.models_overview().await)
    }

    async fn delete_llm_profile(&self, name: &str, persist: bool) -> Result<ModelsOverviewDto> {
        let _change = self.config_changes.lock().await;
        let mut next_cfg = self.runtime.read().await.config.clone();
        if next_cfg.llm.active_profile == name {
            anyhow::bail!("节点 '{name}' 正在作为 L2 快路径引擎使用，请先切换后再删除");
        }
        if next_cfg.llm.semantic_verifier.enabled && next_cfg.llm.semantic_verifier.profile == name
        {
            anyhow::bail!("节点 '{name}' 正在作为 L3 语境纠错引擎使用，请先切换或关闭后再删除");
        }
        if next_cfg.llm.profiles.remove(name).is_none() {
            anyhow::bail!("未找到节点 '{name}'");
        }
        if next_cfg.llm.semantic_verifier.profile == name {
            // Never redirect a disabled verifier to an arbitrary remaining endpoint.
            next_cfg.llm.semantic_verifier.profile = "disabled".to_string();
        }
        next_cfg.validate()?;
        if persist {
            let target = self
                .config_path
                .clone()
                .or_else(ZetaConfig::default_config_path)
                .ok_or_else(|| anyhow::anyhow!("cannot determine config.toml path"))?;
            next_cfg.save_to(&target)?;
        }
        let new_lex = Arc::new(EnglishLexicon::from_config(&next_cfg));
        let new_llm = self.build_llm_client(&next_cfg).await;
        {
            let mut rt = self.runtime.write().await;
            rt.config = next_cfg.clone();
            rt.lexicon = new_lex.clone();
            rt.llm = new_llm;
            rt.reload_count += 1;
            rt.last_reload_error = None;
        }
        self.propagate_hot_reload(&next_cfg, &new_lex).await;
        Ok(self.models_overview().await)
    }

    async fn probe_llm_profile(&self, name: &str) -> ProfileProbeResult {
        let llm = self.runtime.read().await.llm.clone();
        let start = Instant::now();
        match llm.probe_profile(name).await {
            Ok(detail) => ProfileProbeResult {
                name: name.to_string(),
                ok: true,
                detail,
                latency_ms: start.elapsed().as_millis() as u64,
            },
            Err(e) => ProfileProbeResult {
                name: name.to_string(),
                ok: false,
                detail: e.to_string(),
                latency_ms: start.elapsed().as_millis() as u64,
            },
        }
    }

    async fn select_local_backend(
        &self,
        mode: LocalBackendMode,
        model_id: Option<String>,
        ollama_profile: Option<String>,
        persist: bool,
    ) -> Result<ModelsOverviewDto> {
        let _change = self.config_changes.lock().await;
        let mut next_cfg = self.runtime.read().await.config.clone();
        if let Some(mid) = model_id {
            next_cfg.llm.managed_local.model_id = mid;
        }
        match mode {
            LocalBackendMode::ManagedLocal => {
                next_cfg.llm.active_profile = "managed_local".to_string();
            }
            LocalBackendMode::ExternalOllama => {
                if let Some(name) = &ollama_profile {
                    if !next_cfg.llm.profiles.contains_key(name) {
                        anyhow::bail!("未找到节点 '{name}'");
                    }
                }
                let target_prof = ollama_profile
                    .or_else(|| {
                        next_cfg
                            .llm
                            .profiles
                            .iter()
                            .find(|(_, p)| p.kind == zeta_core::LlmProviderKind::Ollama)
                            .map(|(k, _)| k.clone())
                    })
                    .unwrap_or_else(|| "remote_ollama".to_string());
                next_cfg.llm.active_profile = target_prof;
            }
            LocalBackendMode::Disabled => {
                next_cfg.llm.active_profile = "disabled".to_string();
            }
        }
        next_cfg.validate()?;
        if persist {
            let target = self
                .config_path
                .clone()
                .or_else(ZetaConfig::default_config_path)
                .ok_or_else(|| anyhow::anyhow!("cannot determine config.toml path"))?;
            next_cfg.save_to(&target)?;
        }
        let new_lex = Arc::new(EnglishLexicon::from_config(&next_cfg));
        let new_llm = self.build_llm_client(&next_cfg).await;
        {
            let mut rt = self.runtime.write().await;
            rt.config = next_cfg.clone();
            rt.lexicon = new_lex.clone();
            rt.llm = new_llm;
            rt.reload_count += 1;
            rt.last_reload_error = None;
        }
        self.propagate_hot_reload(&next_cfg, &new_lex).await;
        Ok(self.models_overview().await)
    }

    async fn set_tab_picker_grid(&self, is_grid: bool) {
        self.tab_picker_grid
            .store(is_grid, std::sync::atomic::Ordering::Relaxed);
        let mut guard = self.sessions.lock().await;
        for entry in guard.values_mut() {
            entry.engine.set_tab_picker_grid(is_grid);
        }
    }

    async fn reload_theme_from_disk(&self) {
        match ThemeConfig::load_or_default(None) {
            Ok(theme) => {
                let is_grid = theme.tab_picker_layout == TabPickerLayout::Grid;
                let prev = self
                    .tab_picker_grid
                    .load(std::sync::atomic::Ordering::Relaxed);
                self.set_tab_picker_grid(is_grid).await;
                if is_grid != prev {
                    tracing::info!(
                        tab_picker_layout = ?theme.tab_picker_layout,
                        "hot-reloaded theme.toml tab_picker_layout"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "ignoring malformed theme.toml during hot-reload"
                );
            }
        }
    }

    /// Atomically reloads `config.toml` and user lexicon. Preserves previous live config on error.
    async fn reload_from_disk(&self) -> (bool, u64, Option<String>) {
        let _change = self.config_changes.lock().await;
        self.reload_theme_from_disk().await;
        let loaded = ZetaConfig::load_or_default(self.config_path.as_deref());
        match loaded {
            Ok(new_cfg) => {
                let new_lex = Arc::new(EnglishLexicon::from_config(&new_cfg));
                let new_llm = self.build_llm_client(&new_cfg).await;
                let count = {
                    let mut rt = self.runtime.write().await;
                    rt.config = new_cfg.clone();
                    rt.lexicon = new_lex.clone();
                    rt.llm = new_llm;
                    rt.reload_count += 1;
                    rt.last_reload_error = None;
                    rt.reload_count
                };
                self.propagate_hot_reload(&new_cfg, &new_lex).await;
                tracing::info!(
                    reload_count = count,
                    input_mode = ?new_cfg.general.input_mode,
                    llm_profile = %new_cfg.llm.active_profile,
                    semantic_enabled = new_cfg.llm.semantic_verifier.enabled,
                    "hot-reloaded configuration and user lexicon"
                );
                (true, count, None)
            }
            Err(e) => {
                let msg = format!("{e:#}");
                tracing::warn!(error = %msg, "config hot-reload rejected; keeping previous config");
                let count = {
                    let mut rt = self.runtime.write().await;
                    rt.last_reload_error = Some(msg.clone());
                    rt.reload_count
                };
                (false, count, Some(msg))
            }
        }
    }

    async fn apply_runtime_patch(
        &self,
        patch: RuntimeConfigPatch,
        persist: bool,
    ) -> Result<ConfigSummary> {
        let _change = self.config_changes.lock().await;
        let mut next_cfg = self.runtime.read().await.config.clone();
        if patch.voice.is_some() || patch.voice_key.is_some() {
            voice::apply_settings(&mut next_cfg, patch.voice, patch.voice_key)?;
        }
        if let Some(mode) = patch.input_mode {
            next_cfg.general.input_mode = mode;
        }
        if let Some(prof) = patch.llm_active_profile {
            next_cfg.llm.active_profile = prof;
        }
        if let Some(en) = patch.semantic_enabled {
            next_cfg.llm.semantic_verifier.enabled = en;
        }
        if let Some(am) = patch.semantic_apply_mode {
            next_cfg.llm.semantic_verifier.apply_mode = am;
        }
        if let Some(sp) = patch.semantic_profile {
            next_cfg.llm.semantic_verifier.profile = sp;
        }
        if let Some(idle) = patch.semantic_idle_ms {
            next_cfg.llm.semantic_verifier.idle_ms = idle.clamp(200, 5_000);
        }
        if let Some(max_req) = patch.daily_max_requests {
            next_cfg.llm.semantic_verifier.daily_max_requests = max_req;
        }
        if let Some(max_cost) = patch.daily_max_cost_usd {
            next_cfg.llm.semantic_verifier.daily_max_cost_usd = max_cost.max(0.0);
        }
        if let Some(done) = patch.onboarding_completed {
            next_cfg.general.onboarding_completed = done;
        }
        next_cfg.validate()?;

        if persist {
            let target = self
                .config_path
                .clone()
                .or_else(ZetaConfig::default_config_path)
                .ok_or_else(|| anyhow::anyhow!("cannot determine config.toml path to persist"))?;
            next_cfg.save_to(&target)?;
        }

        let new_lex = Arc::new(EnglishLexicon::from_config(&next_cfg));
        let new_llm = self.build_llm_client(&next_cfg).await;
        {
            let mut rt = self.runtime.write().await;
            rt.config = next_cfg.clone();
            rt.lexicon = new_lex.clone();
            rt.llm = new_llm;
            rt.reload_count += 1;
            rt.last_reload_error = None;
        }
        self.propagate_hot_reload(&next_cfg, &new_lex).await;
        Ok(self.config_summary().await)
    }

    async fn propagate_hot_reload(&self, cfg: &ZetaConfig, lex: &Arc<EnglishLexicon>) {
        self.voice_pool.clear().await;
        let mut sessions = self.sessions.lock().await;
        for entry in sessions.values_mut() {
            if let Some(h) = entry.pending_llm.take() {
                h.abort();
            }
            if let Some(h) = entry.pending_semantic.take() {
                h.abort();
            }
            entry.async_update = None;
            entry.collection = None;
            entry.manual.cancel_pending();
            entry.engine.apply_hot_reload(cfg.clone(), lex.clone());
            if let Some(tx) = &entry.push_tx {
                let _ = tx.send(DaemonResponse::VoiceSettings { config: cfg.voice.clone() });
            }
        }
    }

    async fn reap_stale_sessions(&self) -> usize {
        let mut sessions = self.sessions.lock().await;
        let before = sessions.len();
        sessions.retain(|_, entry| {
            let keep = entry.last_active.elapsed() <= SESSION_IDLE_TTL;
            if !keep {
                if let Some(h) = entry.pending_llm.take() {
                    h.abort();
                }
                if let Some(h) = entry.pending_semantic.take() {
                    h.abort();
                }
            }
            keep
        });
        while sessions.len() > MAX_ACTIVE_SESSIONS {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, e)| e.last_active)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                if let Some(mut removed) = sessions.remove(&key) {
                    if let Some(h) = removed.pending_llm.take() {
                        h.abort();
                    }
                    if let Some(h) = removed.pending_semantic.take() {
                        h.abort();
                    }
                }
            } else {
                break;
            }
        }
        before.saturating_sub(sessions.len())
    }

    async fn run_doctor(&self) -> DoctorReport {
        let (cfg, llm, last_err) = {
            let rt = self.runtime.read().await;
            (rt.config.clone(), rt.llm.clone(), rt.last_reload_error.clone())
        };
        let mut checks = Vec::new();

        // 1. Config & hot-reload health
        if let Some(err) = last_err {
            checks.push(DoctorCheck {
                id: "config".into(),
                title: "Configuration & Hot Reload".into(),
                status: CheckSeverity::Warn,
                detail: format!("Running last good config; latest reload failed: {err}"),
                hint: Some("Fix config.toml syntax and run `zeta-cli reload`.".into()),
            });
        } else {
            checks.push(DoctorCheck {
                id: "config".into(),
                title: "Configuration & Hot Reload".into(),
                status: CheckSeverity::Ok,
                detail: format!(
                    "Valid (mode={:?}, schema={}, path={})",
                    cfg.general.input_mode,
                    cfg.general.rime_schema,
                    self.config_path
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "default".into())
                ),
                hint: None,
            });
        }

        // 2. Pinyin / Rime engine
        let rime_ok = self.pinyin.name() == "librime";
        checks.push(DoctorCheck {
            id: "pinyin".into(),
            title: "Pinyin Engine (librime)".into(),
            status: if rime_ok {
                CheckSeverity::Ok
            } else {
                CheckSeverity::Warn
            },
            detail: format!(
                "engine={}, schema={}, shared_dir={}",
                self.pinyin.name(),
                cfg.general.rime_schema,
                cfg.general.rime_shared_data_dir.display()
            ),
            hint: if rime_ok {
                None
            } else {
                Some("Run `zeta-cli init` to install rime-ice & wanxiang grammar.".into())
            },
        });

        if cfg.general.rime_manual_learning || self.pinyin.supports_word_learning() {
            let enabled = self.pinyin.supports_word_learning();
            checks.push(DoctorCheck {
                id: "rime_manual_learning".into(),
                title: "Tab word learning".into(),
                status: if enabled && cfg.general.rime_manual_learning {
                    CheckSeverity::Ok
                } else {
                    CheckSeverity::Warn
                },
                detail: format!("private dictionary active={enabled}"),
                hint: (!enabled || !cfg.general.rime_manual_learning).then(||
                    "Check the deployed rime_ice schema and librime 1.18+ and restart zeta-daemon.".into()),
            });
        }

        // 3. Wanxiang N-gram grammar file (when using rime_ice)
        let has_gram = self.pinyin.active().is_some_and(|a| a.wanxiang);
        checks.push(DoctorCheck {
            id: "grammar".into(),
            title: "N-gram Language Model".into(),
            status: if has_gram {
                CheckSeverity::Ok
            } else {
                CheckSeverity::Warn
            },
            detail: if has_gram {
                "Wanxiang grammar enabled".into()
            } else {
                "Wanxiang grammar inactive".into()
            },
            hint: if has_gram {
                None
            } else {
                Some("Optional but recommended for much higher Chinese phrase accuracy.".into())
            },
        });

        // 4. Window tracker
        let win = self.active_window.read().await.clone();
        checks.push(DoctorCheck {
            id: "window_tracker".into(),
            title: "Active Window Tracker".into(),
            status: CheckSeverity::Ok,
            detail: format!(
                "tracker={}, current_class='{}'",
                self.window_tracker.name(),
                win.app_class
            ),
            hint: None,
        });

        // 5. Fast-path L2 LLM probe
        if cfg.llm.active_profile == "disabled" {
            checks.push(DoctorCheck {
                id: "llm_fast".into(),
                title: "Fast-Path L2 LLM".into(),
                status: CheckSeverity::Warn,
                detail: "Disabled (running L0+L1 standalone)".into(),
                hint: Some("Enable local Ollama/llama.cpp profile for contextual reranking.".into()),
            });
        } else {
            match llm.probe_profile(&cfg.llm.active_profile).await {
                Ok(msg) => checks.push(DoctorCheck {
                    id: "llm_fast".into(),
                    title: "Fast-Path L2 LLM".into(),
                    status: CheckSeverity::Ok,
                    detail: format!("profile={} — {msg}", cfg.llm.active_profile),
                    hint: None,
                }),
                Err(e) => checks.push(DoctorCheck {
                    id: "llm_fast".into(),
                    title: "Fast-Path L2 LLM".into(),
                    status: CheckSeverity::Fail,
                    detail: format!("profile={} unreachable: {e}", cfg.llm.active_profile),
                    hint: Some("Verify local Ollama / llama-server service is active.".into()),
                }),
            }
        }

        // 6. Async semantic verifier probe + budget status
        let sv = &cfg.llm.semantic_verifier;
        if !sv.enabled || sv.profile == "disabled" {
            checks.push(DoctorCheck {
                id: "semantic_verifier".into(),
                title: "Async Semantic Verifier".into(),
                status: CheckSeverity::Ok,
                detail: "Disabled by configuration".into(),
                hint: Some("Run `zeta-cli semantic suggest` to enable.".into()),
            });
        } else {
            let budget_res = self
                .telemetry
                .check_cloud_budget(sv.daily_max_requests, sv.daily_max_cost_usd);
            match llm.probe_profile(&sv.profile).await {
                Ok(msg) => {
                    let (status, detail, hint) = match budget_res {
                        Ok(()) => (
                            CheckSeverity::Ok,
                            format!("profile={} ({:?}) — {msg}", sv.profile, sv.apply_mode),
                            None,
                        ),
                        Err(b_err) => (
                            CheckSeverity::Warn,
                            format!("profile={} reachable, but paused: {b_err}", sv.profile),
                            Some("Increase daily_max_requests / daily_max_cost_usd or reset stats.".into()),
                        ),
                    };
                    checks.push(DoctorCheck {
                        id: "semantic_verifier".into(),
                        title: "Async Semantic Verifier".into(),
                        status,
                        detail,
                        hint,
                    });
                }
                Err(e) => checks.push(DoctorCheck {
                    id: "semantic_verifier".into(),
                    title: "Async Semantic Verifier".into(),
                    status: CheckSeverity::Fail,
                    detail: format!("profile={} failed: {e}", sv.profile),
                    hint: Some("Check OPENROUTER_API_KEY in ~/.config/zeta/secrets.env and proxy.".into()),
                }),
            }
        }

        let status = self.personal.as_ref().map(|p| p.service.status());
        checks.push(DoctorCheck {
            id: "personal".into(),
            title: "Personal dictionary".into(),
            status: if status.as_ref().is_some_and(|s| !s.read_only && s.save_error.is_none()) {
                CheckSeverity::Ok
            } else {
                CheckSeverity::Warn
            },
            detail: status.map_or_else(|| "unavailable".into(), |s| format!(
                "visible={}, saved={}, pending={}, paused={}, read_only={}, save_error={}",
                s.visible.seq, s.saved.seq, s.pending_writes, s.paused, s.read_only, s.save_error.is_some()
            )),
            hint: None,
        });

        // 7. Memory DB
        let mem_count = self.memory.list_entries(1000).map(|v| v.len()).unwrap_or(0);
        checks.push(DoctorCheck {
            id: "memory_db".into(),
            title: "SQLite Correction Memory".into(),
            status: CheckSeverity::Ok,
            detail: format!(
                "{} entry(s) at {}",
                mem_count,
                cfg.resolved_memory_db_path().display()
            ),
            hint: None,
        });

        let ok = checks.iter().all(|c| c.status != CheckSeverity::Fail);
        DoctorReport {
            ok,
            protocol_version: PROTOCOL_VERSION,
            daemon_version: env!("CARGO_PKG_VERSION").to_string(),
            checks,
        }
    }
}

fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars.iter().take(6).collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn spawn_config_watcher(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut last_cfg_mtime = state.config_path.as_deref().and_then(file_mtime);
        let words_path = {
            let rt = state.runtime.read().await;
            rt.config.resolved_user_words_path()
        };
        let mut last_words_mtime = file_mtime(&words_path);
        let theme_path = ThemeConfig::default_theme_path();
        let mut last_theme_mtime = theme_path.as_deref().and_then(file_mtime);

        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.tick().await;
        loop {
            interval.tick().await;
            let cur_cfg_mtime = state.config_path.as_deref().and_then(file_mtime);
            let cur_words_path = {
                let rt = state.runtime.read().await;
                rt.config.resolved_user_words_path()
            };
            let cur_words_mtime = file_mtime(&cur_words_path);
            let cur_theme_mtime = theme_path.as_deref().and_then(file_mtime);

            if cur_cfg_mtime != last_cfg_mtime || cur_words_mtime != last_words_mtime {
                last_cfg_mtime = cur_cfg_mtime;
                last_words_mtime = cur_words_mtime;
                last_theme_mtime = cur_theme_mtime;
                let _ = state.reload_from_disk().await;
            } else if cur_theme_mtime != last_theme_mtime {
                last_theme_mtime = cur_theme_mtime;
                state.reload_theme_from_disk().await;
            }
        }
    });
}

fn spawn_session_reaper(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.tick().await;
        loop {
            interval.tick().await;
            let reaped = state.reap_stale_sessions().await;
            if reaped > 0 {
                tracing::debug!(reaped, "reaped idle IME sessions");
            }
            let (is_managed, idle_secs) = {
                let rt = state.runtime.read().await;
                (
                    rt.config.llm.active_profile == "managed_local",
                    rt.config.llm.managed_local.idle_sleep_secs,
                )
            };
            if is_managed {
                state.sidecar.maybe_sleep_if_idle(idle_secs).await;
            }
        }
    });
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "zeta_daemon=info,zeta_core=info,zeta_llm=info".into()),
        )
        .init();

    let args = Args::parse();
    #[cfg(feature = "rime")]
    if let Some(shared) = args.deploy_rime { return pinyin::deploy(&shared); }
    let config_path = args.config.clone().or_else(ZetaConfig::default_config_path);
    let config = ZetaConfig::load_or_default(config_path.as_deref())?;
    let socket_path = args.socket.unwrap_or_else(|| config.resolved_socket_path());

    let db_path = config.resolved_memory_db_path();
    let store_config = zeta_personal::StoreConfig::beside_legacy(&db_path);
    // An unsafe alias must never open the personal file as legacy corrections.
    let memory = Arc::new(if store_config.is_err() {
        tracing::warn!("unsafe dictionary path, using in-memory corrections");
        MemoryStore::open_in_memory()?
    } else {
        MemoryStore::open(&db_path)?
    });
    let service = match store_config.map_err(anyhow::Error::from)
        .and_then(|cfg| personal::open(cfg, &memory))
    {
        Ok(service) => Some(service),
        Err(_) => {
            tracing::warn!("personal dictionary unavailable, continuing without learning");
            None
        }
    };
    let pinyin = Arc::new(pinyin::LivePinyin::start(&config, args.mock_pinyin, service.is_some()));

    let stats_path = config.resolved_stats_path();
    let telemetry = Arc::new(TelemetryStore::open(Some(stats_path)));
    let sidecar = Arc::new(ManagedLlamaSidecar::new());
    let assets = Arc::new(ManagedAssetInstaller::new());
    let lexicon = Arc::new(EnglishLexicon::from_config(&config));
    let mut init_llm_cfg = config.llm.clone();
    if init_llm_cfg.active_profile == "managed_local" {
        if let Some(prof) = sidecar
            .sync_with_config(true, &init_llm_cfg.managed_local)
            .await
        {
            init_llm_cfg
                .profiles
                .insert("managed_local".to_string(), prof);
        }
    }
    let llm = Arc::new(LlmClient::new(init_llm_cfg));

    let active_window = Arc::new(RwLock::new(WindowInfo::default()));
    let window_tracker = detect_window_tracker();
    window_tracker.spawn(active_window.clone());

    let initial_theme = ThemeConfig::load_or_default(None).unwrap_or_default();
    let state = Arc::new(DaemonState {
        voice_pool: Default::default(),
        config_path,
        config_changes: Mutex::new(()),
        runtime: RwLock::new(RuntimeBundle {
            config: config.clone(),
            lexicon,
            llm,
            reload_count: 0,
            last_reload_error: None,
        }),
        personal: service.map(|s| personal::Personal::new(s, pinyin.clone())),
        pinyin,
        memory,
        telemetry,
        sidecar,
        assets,
        window_tracker,
        active_window,
        tab_picker_grid: std::sync::atomic::AtomicBool::new(
            initial_theme.tab_picker_layout == TabPickerLayout::Grid,
        ),
        sessions: Mutex::new(HashMap::new()),
    });

    spawn_config_watcher(state.clone());
    spawn_session_reaper(state.clone());

    #[cfg(unix)]
    {
        let st_hup = state.clone();
        if let Ok(mut hup) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        {
            tokio::spawn(async move {
                while hup.recv().await.is_some() {
                    tracing::info!("received SIGHUP; triggering config hot reload");
                    let _ = st_hup.reload_from_disk().await;
                }
            });
        }
    }

    let mut listener = AsyncIpcListener::bind(&socket_path)
        .with_context(|| format!("binding IPC endpoint {}", socket_path.display()))?;
    tracing::info!(
        endpoint = %socket_path.display(),
        protocol_version = PROTOCOL_VERSION,
        pinyin = state.pinyin.name(),
        tracker = state.window_tracker.name(),
        llm_profile = %config.llm.active_profile,
        "zeta-daemon listening"
    );

    // Service managers normally send SIGTERM. Let the private Rime profile
    // drop on that path as well as on an interactive Ctrl-C.
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async {
        #[cfg(unix)]
        tokio::select! {
            _ = terminate.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        #[cfg(windows)]
        tokio::select! {
            _ = zeta_windows::wait_for_setup_stop() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        #[cfg(not(any(unix, windows)))]
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let st = state.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_connection(stream, st).await {
                                tracing::debug!(error = %e, "client connection closed");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "IPC accept failed");
                    }
                }
            }
            _ = &mut shutdown => {
                tracing::info!("shutting down zeta-daemon");
                break;
            }
        }
    }

    if let Some(personal) = &state.personal
        && personal.service.shutdown().is_err()
    {
        tracing::error!("personal dictionary has unsaved changes at shutdown");
    }
    state.sidecar.stop().await;
    state.telemetry.flush();
    listener.cleanup();
    Ok(())
}

async fn handle_connection(stream: AsyncIpcStream, state: Arc<DaemonState>) -> Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<DaemonRequest>(&line) {
            Ok(DaemonRequest::VoiceStart { config }) => {
                return voice::serve(&state, config, lines, writer).await;
            }
            Ok(DaemonRequest::Subscribe { session_id }) => {
                let (tx, mut rx) = mpsc::unbounded_channel();
                {
                    let (cfg, lex) = {
                        let rt = state.runtime.read().await;
                        (rt.config.clone(), rt.lexicon.clone())
                    };
                    let mut sessions = state.sessions.lock().await;
                    let entry = sessions
                        .entry(session_id.clone())
                        .or_insert_with(|| state.create_session_entry(&cfg, &lex));
                    entry.last_active = Instant::now();
                    let _ = tx.send(DaemonResponse::VoiceSettings { config: cfg.voice });
                    entry.push_tx = Some(tx);
                }
                let mut ok_line = serde_json::to_string(&DaemonResponse::OK)?;
                ok_line.push('\n');
                writer.write_all(ok_line.as_bytes()).await?;
                writer.flush().await?;

                while let Some(pushed) = rx.recv().await {
                    let mut encoded = serde_json::to_string(&pushed)?;
                    encoded.push('\n');
                    if writer.write_all(encoded.as_bytes()).await.is_err()
                        || writer.flush().await.is_err()
                    {
                        break;
                    }
                }
                return Ok(());
            }
            Ok(req) => {
                let resp = dispatch_request(req, &state).await;
                let mut encoded = serde_json::to_string(&resp)?;
                encoded.push('\n');
                writer.write_all(encoded.as_bytes()).await?;
                writer.flush().await?;
            }
            Err(e) => {
                let resp = DaemonResponse::Error {
                    message: format!("invalid JSON request: {e}"),
                };
                let mut encoded = serde_json::to_string(&resp)?;
                encoded.push('\n');
                writer.write_all(encoded.as_bytes()).await?;
                writer.flush().await?;
            }
        }
    }
    Ok(())
}

async fn dispatch_request(req: DaemonRequest, state: &Arc<DaemonState>) -> DaemonResponse {
    match req {
        DaemonRequest::Ping => {
            let rt = state.runtime.read().await;
            DaemonResponse::Pong {
                protocol_version: PROTOCOL_VERSION,
                version: env!("CARGO_PKG_VERSION").to_string(),
                pinyin_engine: state.pinyin.name().to_string(),
                llm_profile: rt.config.llm.active_profile.clone(),
            }
        }
        DaemonRequest::Status => {
            let tracked = state.active_window.read().await.clone();
            let count = state.sessions.lock().await.len();
            let rt = state.runtime.read().await;
            let sv = &rt.config.llm.semantic_verifier;
            let budget_tripped = state
                .telemetry
                .check_cloud_budget(sv.daily_max_requests, sv.daily_max_cost_usd)
                .is_err();
            DaemonResponse::Status {
                protocol_version: PROTOCOL_VERSION,
                active_sessions: count,
                window_tracker: state.window_tracker.name().to_string(),
                hyprland_class: tracked.app_class,
                hyprland_title: tracked.app_title,
                pinyin_engine: state.pinyin.name().to_string(),
                llm_profile: rt.config.llm.active_profile.clone(),
                input_mode: rt.config.general.input_mode,
                semantic_enabled: sv.enabled,
                semantic_apply_mode: sv.apply_mode,
                cloud_budget_tripped: budget_tripped,
                last_reload_error: rt.last_reload_error.clone(),
            }
        }
        DaemonRequest::GetStats => {
            let (max_req, max_cost) = {
                let rt = state.runtime.read().await;
                (
                    rt.config.llm.semantic_verifier.daily_max_requests,
                    rt.config.llm.semantic_verifier.daily_max_cost_usd,
                )
            };
            DaemonResponse::Stats {
                stats: state.telemetry.snapshot(max_req, max_cost),
            }
        }
        DaemonRequest::ResetStats => {
            state.telemetry.reset();
            DaemonResponse::OK
        }
        DaemonRequest::ReloadConfig => {
            let (ok, reload_count, error) = state.reload_from_disk().await;
            let config = state.config_summary().await;
            DaemonResponse::Reloaded {
                ok,
                reload_count,
                error,
                config,
            }
        }
        DaemonRequest::GetConfig => DaemonResponse::Config {
            config: state.config_summary().await,
        },
        DaemonRequest::UpdateRuntimeConfig { patch, persist } => {
            match state.apply_runtime_patch(patch, persist).await {
                Ok(config) => DaemonResponse::Config { config },
                Err(e) => DaemonResponse::Error {
                    message: format!("updating runtime config failed: {e:#}"),
                },
            }
        }
        DaemonRequest::Doctor => DaemonResponse::Doctor {
            report: state.run_doctor().await,
        },
        DaemonRequest::ListMemory { limit } => match state.memory.list_entries(limit) {
            Ok(records) => DaemonResponse::MemoryList {
                entries: records
                    .into_iter()
                    .map(|r| MemoryEntryDto {
                        app_category: r.app_category,
                        sub_mode: r.sub_mode,
                        raw_input: r.raw_input,
                        preferred_text: r.preferred_text,
                        preferred_lang: r.preferred_lang,
                        count: r.count,
                        updated_at: r.updated_at,
                    })
                    .collect(),
            },
            Err(e) => DaemonResponse::Error {
                message: format!("listing memory failed: {e}"),
            },
        },
        DaemonRequest::CollectCandidate { session_id, token, key } => {
            DaemonResponse::Personal(personal::collect_candidate(state, &session_id, &token, key).await)
        }
        DaemonRequest::Personal { command } => {
            DaemonResponse::Personal(personal::request(state, command).await)
        }
        DaemonRequest::ConfirmLearning { session_id, token } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(&session_id)
                && let Some(personal) = &state.personal
                && entry.manual.confirm(&token, personal).is_err()
            {
                tracing::warn!("could not apply confirmed manual word");
                return DaemonResponse::Error { message: "manual learning failed".into() };
            }
            DaemonResponse::OK
        }
        DaemonRequest::ForgetMemory { raw } => match state.memory.forget(&raw) {
            Ok(deleted) => DaemonResponse::MemoryModified { deleted },
            Err(e) => DaemonResponse::Error {
                message: format!("forgetting memory failed: {e}"),
            },
        },
        DaemonRequest::ClearMemory => match state.memory.clear_all() {
            Ok(deleted) => DaemonResponse::MemoryModified { deleted },
            Err(e) => DaemonResponse::Error {
                message: format!("clearing memory failed: {e}"),
            },
        },
        DaemonRequest::GetTheme => {
            let path = ThemeConfig::default_theme_path();
            let theme = ThemeConfig::load_or_default(path.as_deref()).unwrap_or_default();
            DaemonResponse::Theme {
                theme,
                path: path.map(|p| p.display().to_string()),
            }
        }
        DaemonRequest::UpdateTheme { theme, persist } => {
            let path = ThemeConfig::default_theme_path();
            if persist {
                if let Some(ref p) = path {
                    if let Err(e) = theme.save_to(p) {
                        return DaemonResponse::Error {
                            message: format!("saving theme.toml failed: {e}"),
                        };
                    }
                }
            }
            let is_grid = theme.tab_picker_layout == TabPickerLayout::Grid;
            state.set_tab_picker_grid(is_grid).await;
            DaemonResponse::Theme {
                theme,
                path: path.map(|p| p.display().to_string()),
            }
        }
        DaemonRequest::GetUserWords => {
            let path = state.runtime.read().await.config.resolved_user_words_path();
            let content = std::fs::read_to_string(&path).unwrap_or_default();
            DaemonResponse::UserWords {
                path: path.display().to_string(),
                content,
            }
        }
        DaemonRequest::SaveUserWords { content } => {
            let path = state.runtime.read().await.config.resolved_user_words_path();
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&path, &content) {
                return DaemonResponse::Error {
                    message: format!("writing user_words.txt failed: {e}"),
                };
            }
            let _ = state.reload_from_disk().await;
            DaemonResponse::UserWords {
                path: path.display().to_string(),
                content,
            }
        }
        DaemonRequest::GetModels => DaemonResponse::Models {
            overview: state.models_overview().await,
        },
        DaemonRequest::DownloadModel { model_id, mirror } => {
            let m = mirror.unwrap_or(state.runtime.read().await.config.llm.managed_local.mirror);
            match state
                .sidecar
                .start_download(&model_id, m, state.clone().refresh_managed_model())
                .await
            {
                Ok(url) => DaemonResponse::DownloadStarted { model_id, url },
                Err(e) => DaemonResponse::Error {
                    message: format!("starting download failed: {e:#}"),
                },
            }
        }
        DaemonRequest::SelectLocalBackend {
            mode,
            model_id,
            ollama_profile,
            persist,
        } => match state
            .select_local_backend(mode, model_id, ollama_profile, persist)
            .await
        {
            Ok(overview) => DaemonResponse::Models { overview },
            Err(e) => DaemonResponse::Error {
                message: format!("switching local backend failed: {e:#}"),
            },
        },
        DaemonRequest::UpsertLlmProfile { profile, persist } => {
            match state.upsert_llm_profile(profile, persist).await {
                Ok(overview) => DaemonResponse::Models { overview },
                Err(e) => DaemonResponse::Error {
                    message: format!("saving LLM profile failed: {e:#}"),
                },
            }
        }
        DaemonRequest::DeleteLlmProfile { name, persist } => {
            match state.delete_llm_profile(&name, persist).await {
                Ok(overview) => DaemonResponse::Models { overview },
                Err(e) => DaemonResponse::Error {
                    message: format!("deleting LLM profile failed: {e:#}"),
                },
            }
        }
        DaemonRequest::ListVoiceInputs => match platform::Capture::input_devices().await {
            Ok(inputs) => DaemonResponse::VoiceInputs { inputs },
            Err(message) => DaemonResponse::Error {
                message: message.into(),
            },
        },
        DaemonRequest::ProbeVoice { config, key } => DaemonResponse::ProfileProbe {
            result: voice::probe(state, config, key).await,
        },
        DaemonRequest::ProbeLlmProfile { name } => DaemonResponse::ProfileProbe {
            result: state.probe_llm_profile(&name).await,
        },
        DaemonRequest::GetAssets => {
            let cfg = state.runtime.read().await.config.clone();
            DaemonResponse::Assets {
                status: state.assets.status(&cfg, state.pinyin.name(), state.pinyin.active().as_ref()).await,
            }
        }
        DaemonRequest::InstallRimeDict {
            include_wanxiang,
            mirror,
        } => {
            let m = mirror.unwrap_or(state.runtime.read().await.config.llm.managed_local.mirror);
            if !state.pinyin.can_install {
                return DaemonResponse::Error { message: "当前服务未启用 Rime 引擎，无法安装词库".into() };
            }
            let owner = state.clone();
            match state
                .assets
                .start_rime_dict_install(include_wanxiang, m, move |bundle| async move {
                    owner.activate_rime(bundle).await
                })
                .await
            {
                Ok(detail) => DaemonResponse::AssetTaskStarted {
                    kind: AssetInstallKind::RimeDict,
                    detail,
                },
                Err(e) => DaemonResponse::Error {
                    message: format!("starting rime dictionary install failed: {e:#}"),
                },
            }
        }
        DaemonRequest::InstallLlamaRuntime { backend } => {
            match state
                .assets
                .start_llama_runtime_install(
                    backend.unwrap_or(RuntimeBackend::Auto),
                    state.clone().refresh_managed_model(),
                )
                .await
            {
                Ok(detail) => DaemonResponse::AssetTaskStarted {
                    kind: AssetInstallKind::LlamaRuntime,
                    detail,
                },
                Err(e) => DaemonResponse::Error {
                    message: format!("starting llama-server runtime install failed: {e:#}"),
                },
            }
        }
        DaemonRequest::CloseSession { session_id } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(mut removed) = sessions.remove(&session_id) {
                if let Some(h) = removed.pending_llm.take() {
                    h.abort();
                }
                if let Some(h) = removed.pending_semantic.take() {
                    h.abort();
                }
            }
            DaemonResponse::OK
        }
        DaemonRequest::FocusIn {
            session_id,
            app_class,
            app_title,
            is_password,
        }
        | DaemonRequest::SetContext {
            session_id,
            app_class,
            app_title,
            is_password,
        } => {
            let win = state.resolve_window(&app_class, &app_title).await;
            let (cfg, lex) = {
                let rt = state.runtime.read().await;
                (rt.config.clone(), rt.lexicon.clone())
            };
            let mut sessions = state.sessions.lock().await;
            let entry = sessions
                .entry(session_id)
                .or_insert_with(|| state.create_session_entry(&cfg, &lex));
            entry.last_active = Instant::now();
            if let Some(handle) = entry.pending_llm.take() {
                handle.abort();
            }
            if let Some(handle) = entry.pending_semantic.take() {
                handle.abort();
            }
            entry.async_update = None;
            entry.collection = None;
            entry.manual = Default::default();
            entry.engine.set_window(win);
            entry.engine.set_password_field(is_password);
            DaemonResponse::Ok {
                chromium_client: platform::is_chromium_client(&entry.engine.ctx.window.app_class),
            }
        }
        DaemonRequest::Reset { ref session_id } | DaemonRequest::VoiceCommitted { ref session_id } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(session_id) {
                entry.last_active = Instant::now();
                if let Some(handle) = entry.pending_llm.take() {
                    handle.abort();
                }
                if let Some(handle) = entry.pending_semantic.take() {
                    handle.abort();
                }
                entry.async_update = None;
                entry.collection = None;
                entry.manual = Default::default();
                if matches!(req, DaemonRequest::VoiceCommitted { .. }) {
                    entry.engine.voice_committed();
                } else {
                    entry.engine.reset();
                }
            }
            DaemonResponse::OK
        }
        DaemonRequest::VoiceStart { .. } | DaemonRequest::Subscribe { .. } => DaemonResponse::OK,
        DaemonRequest::PollAsync {
            session_id,
            revision,
        } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(&session_id) {
                if let Some(update) = entry.async_update.take() {
                    let upd_rev = match &update {
                        DaemonResponse::AsyncUpdate { revision, .. }
                        | DaemonResponse::SemanticHint { revision, .. }
                        | DaemonResponse::AsyncCommit { revision, .. } => Some(*revision),
                        _ => None,
                    };
                    if upd_rev == Some(revision) {
                        return update;
                    }
                }
            }
            DaemonResponse::NoUpdate
        }
        DaemonRequest::KeyEvent {
            session_id,
            keyval,
            modifiers,
            surrounding_before,
            app_class,
            app_title,
            is_password,
            learning_receipts,
        } => {
            // Pure modifier keydowns (Alt_L, Shift_L, Ctrl_L, Super_L) must not abort in-flight
            // async tasks or clear staged semantic suggestions/hints.
            if keysym::is_modifier(keyval) {
                return DaemonResponse::Action {
                    picker_layout: None,
                    collection: None,
                    learning_token: None,
                    chromium_client: false,
                    action: EngineAction::PassThrough {
                        mode_badge: String::new(),
                        llm_trigger: None,
                        semantic_trigger: None,
                    },
                };
            }

            let maybe_win = if app_class.is_some() || app_title.is_some() {
                Some(
                    state
                        .resolve_window(
                            app_class.as_deref().unwrap_or_default(),
                            app_title.as_deref().unwrap_or_default(),
                        )
                        .await,
                )
            } else {
                let tracked = state.active_window.read().await;
                if !tracked.app_class.is_empty() || !tracked.app_title.is_empty() {
                    Some(tracked.clone())
                } else {
                    None
                }
            };

            let (cfg, lex, llm) = {
                let rt = state.runtime.read().await;
                (rt.config.clone(), rt.lexicon.clone(), rt.llm.clone())
            };

            let (action, chromium_client, learning_token, collection, picker_layout) = {
                let mut sessions = state.sessions.lock().await;
                let entry = sessions
                    .entry(session_id.clone())
                    .or_insert_with(|| state.create_session_entry(&cfg, &lex));
                entry.last_active = Instant::now();

                entry.collection = None;
                entry.manual.cancel_pending();
                let key_gap = entry.last_active.duration_since(entry.last_key);
                entry.last_key = entry.last_active;

                // Hard L0 privacy bypass for native password fields
                if is_password {
                    if let Some(handle) = entry.pending_llm.take() {
                        handle.abort();
                    }
                    if let Some(handle) = entry.pending_semantic.take() {
                        handle.abort();
                    }
                    entry.async_update = None;
                    entry.collection = None;
                    entry.manual = Default::default();
                    entry.engine.set_password_field(true);
                    state.telemetry.record_password_bypass();
                    return DaemonResponse::Action {
                        picker_layout: None,
                        collection: None,
                        learning_token: None,
                        chromium_client: false,
                        action: EngineAction::PassThrough {
                            mode_badge: "隐私直通".to_string(),
                            llm_trigger: None,
                            semantic_trigger: None,
                        },
                    };
                } else if entry.engine.is_password_field() {
                    entry.engine.set_password_field(false);
                }

                if let Some(win) = maybe_win {
                    if entry.engine.ctx.window != win && entry.engine.active_raw().is_empty() {
                        entry.engine.set_window(win);
                    }
                }

                // Cancel any in-flight L2 or semantic verification request immediately on new keystroke
                if let Some(handle) = entry.pending_llm.take() {
                    handle.abort();
                }
                if let Some(handle) = entry.pending_semantic.take() {
                    handle.abort();
                }
                entry.async_update = None;

                let had_pending_suggestion = entry.engine.pending_suggestion().is_some();
                let was_semantic_fix = entry.engine.last_commit_was_semantic_fix();
                let was_picker_active = entry.engine.is_stream_picker_active();

                let ev = KeyEvent { keyval, modifiers };
                let t0 = Instant::now();
                let receipts = learning_receipts && cfg.general.rime_manual_learning;
                if let Some(personal) = &state.personal {
                    // Both modes use the same immutable view for this composition.
                    if entry.engine.active_raw().is_empty() && !entry.engine.is_stream_picker_active() {
                        let view = personal.service.view();
                        entry.engine.set_personal_snapshot(view.snapshot());
                        entry.personal_view = Some(view);
                    }
                    if receipts {
                        entry.engine.use_managed_manual_learning();
                    }
                }
                let action = entry.engine.process_key(&ev, surrounding_before.as_deref());
                let learning_token = entry.engine.take_manual_edit()
                    .filter(|_| receipts && entry.engine.ctx.app_category != zeta_core::AppCategory::Terminal
                        && !entry.engine.ctx.sub_mode.is_pass_through())
                    .and_then(|edit| {
                        let service = &state.personal.as_ref()?.service;
                        if service.status().paused { return None; }
                        entry.manual.stage(edit, &action, surrounding_before.as_deref(), entry.personal_view.clone()?)
                    });
                let collection = if learning_receipts && matches!(action, EngineAction::UpdatePreedit { .. }) {
                    personal::Offer::issue(entry)
                } else {
                    None
                };
                let elapsed_us = t0.elapsed().as_micros() as u64;

                // Record local zero-plaintext telemetry
                let (is_passthrough, is_stream_replace, is_undo_flip, is_picker_commit) =
                    match &action {
                        EngineAction::PassThrough { .. } => (true, false, false, false),
                        EngineAction::UpdatePreedit { .. } => (false, false, false, false),
                        EngineAction::Commit {
                            delete_before_chars,
                            is_undo_flip,
                            candidates,
                            ..
                        } => (
                            false,
                            *delete_before_chars > 0 && !*is_undo_flip && candidates.is_empty(),
                            *is_undo_flip,
                            !candidates.is_empty() || was_picker_active,
                        ),
                    };
                state.telemetry.record_key_event(
                    is_passthrough,
                    elapsed_us,
                    is_stream_replace,
                    is_undo_flip,
                );
                if is_picker_commit {
                    state.telemetry.record_tab_pick();
                }
                if had_pending_suggestion {
                    if entry.engine.last_commit_was_semantic_fix() && !is_passthrough {
                        state.telemetry.record_semantic_accept();
                    } else {
                        state.telemetry.record_semantic_ignore();
                    }
                }
                if is_undo_flip && was_semantic_fix {
                    state.telemetry.record_semantic_undo();
                }

                // Schedule debounced async L2 inference
                let maybe_trigger = match &action {
                    EngineAction::UpdatePreedit { llm_trigger, .. }
                    | EngineAction::PassThrough { llm_trigger, .. } => llm_trigger.clone(),
                    EngineAction::Commit { .. } => None,
                };
                let maybe_semantic = match &action {
                    EngineAction::Commit {
                        semantic_trigger, ..
                    }
                    | EngineAction::PassThrough {
                        semantic_trigger, ..
                    } => semantic_trigger.clone(),
                    EngineAction::UpdatePreedit { .. } => None,
                };

                if let Some(trig) = maybe_trigger {
                    if llm.is_enabled() {
                        let st = state.clone();
                        let llm_c = llm.clone();
                        let sid = session_id.clone();
                        let sv_max_req = cfg.llm.semantic_verifier.daily_max_requests;
                        let sv_max_cost = cfg.llm.semantic_verifier.daily_max_cost_usd;
                        let is_cloud = llm_c.is_profile_cloud(&cfg.llm.active_profile);
                        let correcting = trig
                            .candidates
                            .iter()
                            .any(|c| c.source == zeta_core::CandidateSource::PinyinCorrection);
                        let debounce =
                            typing_debounce(cfg.llm.debounce_ms, key_gap, is_cloud, correcting);
                        let is_managed = cfg.llm.active_profile == "managed_local";
                        let join = tokio::spawn(async move {
                            tokio::time::sleep(debounce).await;
                            if is_managed {
                                st.sidecar.mark_used().await;
                            }
                            if is_cloud
                                && st
                                    .telemetry
                                    .check_cloud_budget(sv_max_req, sv_max_cost)
                                    .is_err()
                            {
                                return;
                            }
                            match llm_c.infer(&trig, None, None).await {
                                Ok(outcome) => {
                                    st.telemetry.record_l2_result(outcome.latency_ms, true);
                                    if outcome.is_cloud {
                                        st.telemetry.record_cloud_usage(
                                            &outcome.model,
                                            outcome.prompt_tokens,
                                            outcome.completion_tokens,
                                        );
                                    }
                                    let is_rewrite = outcome.strategy == LlmStrategy::Rewrite;
                                    let mut guard = st.sessions.lock().await;
                                    if let Some(sess) = guard.get_mut(&sid) {
                                        if let Some(EngineAction::UpdatePreedit {
                                            revision,
                                            preedit,
                                            candidates,
                                            selected_index,
                                            mode_badge,
                                            ..
                                        }) = sess.engine.apply_llm_result(
                                            outcome.revision,
                                            outcome.text,
                                            is_rewrite,
                                        ) {
                                            sess.emit_async(DaemonResponse::AsyncUpdate {
                                                revision,
                                                preedit,
                                                candidates,
                                                selected_index,
                                                mode_badge,
                                            });
                                        }
                                    }
                                }
                                Err(LlmError::PrivacyBlocked(reason)) => {
                                    st.telemetry.record_privacy_block(&reason);
                                }
                                Err(e) => {
                                    st.telemetry.record_l2_result(0, false);
                                    tracing::debug!(error = %e, "L2 async skipped/failed");
                                }
                            }
                        });
                        entry.pending_llm = Some(join.abort_handle());
                    }
                }

                // Schedule idle async high-intelligence sliding-window semantic verification
                if let Some(sem_trig) = maybe_semantic {
                    if llm.is_semantic_verifier_enabled() {
                        let st = state.clone();
                        let llm_c = llm.clone();
                        let sid = session_id.clone();
                        let sv_cfg = cfg.llm.semantic_verifier.clone();
                        let idle = Duration::from_millis(sv_cfg.idle_ms);
                        let is_cloud = llm_c.is_profile_cloud(&sv_cfg.profile);
                        let join = tokio::spawn(async move {
                            tokio::time::sleep(idle).await;
                            if is_cloud
                                && let Err(reason) = st.telemetry.check_cloud_budget(
                                    sv_cfg.daily_max_requests,
                                    sv_cfg.daily_max_cost_usd,
                                )
                            {
                                tracing::warn!(reason = %reason, "semantic verifier paused by daily cloud budget guardrail");
                                return;
                            }
                            st.telemetry.record_semantic_trigger();
                            match llm_c.verify_semantic(&sem_trig).await {
                                Ok(outcome) => {
                                    if outcome.is_cloud {
                                        st.telemetry.record_cloud_usage(
                                            &outcome.model,
                                            outcome.prompt_tokens,
                                            outcome.completion_tokens,
                                        );
                                    }
                                    let Some((tok_id, replacement)) = outcome.fix else {
                                        st.telemetry.record_semantic_outcome(
                                            outcome.latency_ms,
                                            false,
                                            false,
                                            true,
                                        );
                                        return;
                                    };
                                    let mut guard = st.sessions.lock().await;
                                    let Some(sess) = guard.get_mut(&sid) else {
                                        return;
                                    };
                                    let Some(sugg) = sess.engine.prepare_semantic_suggestion(
                                        outcome.revision,
                                        tok_id,
                                        replacement,
                                    ) else {
                                        st.telemetry.record_semantic_outcome(
                                            outcome.latency_ms,
                                            false,
                                            false,
                                            true,
                                        );
                                        return;
                                    };
                                    match sv_cfg.apply_mode {
                                        SemanticApplyMode::Suggest => {
                                            st.telemetry.record_semantic_outcome(
                                                outcome.latency_ms,
                                                true,
                                                false,
                                                true,
                                            );
                                            sess.emit_async(DaemonResponse::SemanticHint {
                                                revision: sugg.revision,
                                                hint: sugg.hint,
                                                mode_badge: "语义建议".to_string(),
                                            });
                                        }
                                        SemanticApplyMode::AutoApply => {
                                            let expected_suffix = sugg.expected_suffix.clone();
                                            if let Some(EngineAction::Commit {
                                                text,
                                                delete_before_chars,
                                                mode_badge,
                                                hint,
                                                ..
                                            }) = sess.engine.accept_pending_suggestion(None)
                                            {
                                                st.telemetry.record_semantic_outcome(
                                                    outcome.latency_ms,
                                                    true,
                                                    true,
                                                    true,
                                                );
                                                sess.emit_async(DaemonResponse::AsyncCommit {
                                                    revision: outcome.revision,
                                                    text,
                                                    delete_before_chars,
                                                    expected_suffix,
                                                    mode_badge,
                                                    hint,
                                                });
                                            }
                                        }
                                    }
                                }
                                Err(LlmError::PrivacyBlocked(reason)) => {
                                    st.telemetry.record_privacy_block(&reason);
                                }
                                Err(e) => {
                                    st.telemetry.record_semantic_outcome(0, false, false, false);
                                    tracing::debug!(error = %e, "semantic verifier skipped/failed");
                                }
                            }
                        });
                        entry.pending_semantic = Some(join.abort_handle());
                    }
                }

                let chromium_client =
                    platform::is_chromium_client(&entry.engine.ctx.window.app_class);
                (
                    action,
                    chromium_client,
                    learning_token,
                    collection,
                    entry.engine.picker_layout(),
                )
            };

            DaemonResponse::Action {
                action,
                chromium_client,
                learning_token,
                collection,
                picker_layout,
            }
        }
    }
}

#[cfg(test)]
mod typing_tests {
    use super::*;

    #[test]
    fn correction_debounce_waits_during_bursts_and_respects_configured_cap() {
        let delay = |ms, gap, cloud, typo| {
            typing_debounce(ms, Duration::from_millis(gap), cloud, typo).as_millis()
        };
        assert_eq!(delay(90, 35, false, true), 90);
        assert!(delay(90, 160, false, true) < 90);
        assert_eq!(delay(90, 160, true, true), 90);
        assert_eq!(delay(90, 160, false, false), 90);
        assert_eq!(delay(0, 160, false, true), 0);
    }
}
