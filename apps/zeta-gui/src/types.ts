export type InputMode = "stream_replace" | "preedit_popup";
export type SemanticApplyMode = "suggest" | "auto_apply";
export type DownloadMirror = "auto" | "hugging_face" | "hf_mirror";
export type LocalBackendMode = "managed_local" | "external_ollama" | "disabled";
export type LlmProviderKind = "openai_compat" | "ollama" | "local_llamacpp";
export type SidecarState =
  | "stopped"
  | "starting"
  | "running"
  | "sleeping"
  | "missing_binary"
  | "missing_model"
  | "error";

export interface DaemonStatus {
  op: "status";
  protocol_version: number;
  active_sessions: number;
  window_tracker: string;
  hyprland_class: string;
  hyprland_title: string;
  pinyin_engine: string;
  llm_profile: string;
  input_mode: InputMode;
  semantic_enabled: boolean;
  semantic_apply_mode: SemanticApplyMode;
  cloud_budget_tripped: boolean;
  last_reload_error?: string;
}

export interface StatsSnapshot {
  uptime_secs: number;
  day_key: string;
  total_keystrokes: number;
  l0_passthrough: number;
  l1_sync_evals: number;
  l1_latency_p50_us: number;
  l1_latency_p99_us: number;
  stream_replaces: number;
  tab_picks: number;
  undo_flips: number;
  l2_requests: number;
  l2_errors: number;
  l2_latency_p50_ms: number;
  l2_latency_p99_ms: number;
  semantic_triggers: number;
  semantic_suggestions: number;
  semantic_accepts: number;
  semantic_auto_applies: number;
  semantic_ignores: number;
  semantic_undos: number;
  semantic_errors: number;
  semantic_latency_p50_ms: number;
  semantic_latency_p99_ms: number;
  privacy_password_blocks: number;
  privacy_app_blocks: number;
  privacy_secret_blocks: number;
  cloud_daily_requests: number;
  cloud_daily_prompt_tokens: number;
  cloud_daily_completion_tokens: number;
  cloud_daily_estimated_cost_usd: number;
  cloud_budget_tripped: boolean;
  daily_max_requests: number;
  daily_max_cost_usd: number;
}

export interface DoctorCheck {
  id: string;
  title: string;
  status: "ok" | "warn" | "fail";
  detail: string;
  hint?: string;
}

export interface DoctorReport {
  ok: boolean;
  protocol_version: number;
  daemon_version: string;
  checks: DoctorCheck[];
}

export interface ModelCatalogEntry {
  id: string;
  display_name: string;
  filename: string;
  size_mb: number;
  min_ram_gb: number;
  tier: string;
  description: string;
  hf_repo: string;
  hf_file: string;
  recommended: boolean;
}

export interface ModelStatusDto {
  entry: ModelCatalogEntry;
  installed: boolean;
  local_path: string;
  file_size_bytes: number;
  active: boolean;
}

export interface DownloadProgressDto {
  model_id: string;
  downloaded_bytes: number;
  total_bytes: number;
  status: string;
  error?: string;
}

export interface LlmProfileDto {
  name: string;
  kind: LlmProviderKind;
  base_url: string;
  model: string;
  has_api_key: boolean;
  api_key_masked?: string;
  api_key_env?: string;
  api_key_env_present: boolean;
  is_local: boolean;
  timeout_ms: number;
}

export interface LlmProfileUpsert {
  name: string;
  kind: LlmProviderKind;
  base_url: string;
  model: string;
  api_key?: string;
  api_key_env?: string;
  is_local: boolean;
  timeout_ms: number;
}

export interface ProfileProbeResult {
  name: string;
  ok: boolean;
  detail: string;
  latency_ms: number;
}

export interface ModelsOverviewDto {
  active_profile: string;
  system_ram_gb: number;
  mirror: DownloadMirror;
  server_bin_found: boolean;
  server_bin_path?: string;
  sidecar_state: SidecarState;
  sidecar_port?: number;
  sidecar_error?: string;
  idle_sleep_secs: number;
  models: ModelStatusDto[];
  active_download?: DownloadProgressDto;
  available_profiles: string[];
  profiles: LlmProfileDto[];
  semantic_enabled: boolean;
  semantic_profile: string;
  semantic_apply_mode: SemanticApplyMode;
  semantic_idle_ms: number;
  daily_max_requests: number;
  daily_max_cost_usd: number;
}

export type TabPickerLayout = "bar" | "grid";

export interface ThemeConfig {
  preset: string;
  font_family: string;
  font_size: number;
  badge_font_size: number;
  background: string;
  border_color: string;
  border_width: number;
  border_radius: number;
  shadow: boolean;
  show_shortcut_hints: boolean;
  tab_picker_layout: TabPickerLayout;
  padding_x: number;
  padding_y: number;
  item_gap: number;
  text_color: string;
  muted_color: string;
  accent_color: string;
  accent_text_color: string;
  semantic_accent_color: string;
  privacy_accent_color: string;
  keycap_bg: string;
  keycap_border: string;
  hint_timeout_ms: number;
  semantic_hint_timeout_ms: number;
}

export interface MemoryEntryDto {
  app_category: string;
  sub_mode: string;
  raw_input: string;
  preferred_text: string;
  preferred_lang: "chinese" | "english" | "mixed";
  count: number;
  updated_at: number;
}

export type VoiceProvider = "bailian" | "doubao" | "openrouter" | "custom";
export type VoiceKeySource = "environment" | "saved" | "shared" | "missing";
export type VoiceCredentials = Partial<Record<VoiceProvider, VoiceKeySource>>;
export interface VoiceKeyEdit { provider: VoiceProvider; key: string }
export interface InputDevice { id: string; label: string }
export interface InputDevices { devices: InputDevice[]; default_id: string | null }

export interface VoiceConfig {
  enabled: boolean;
  hotkey: string;
  input_device?: InputDevice | null;
  mode: "hold" | "toggle";
  active_profile: VoiceProvider;
  bailian: {
    workspace: string;
    region: "cn-beijing" | "ap-southeast-1";
    model: "qwen-audio-3.1-asr-flash-streaming" | "qwen-audio-3.1-asr-flash-message";
    smoothing: boolean;
  };
  doubao_delay: "medium" | "high";
  doubao_smoothing: boolean;
  auto_commit: boolean;
  max_duration_secs: number;
  timeout_secs: number;
  openrouter_model: string;
  api_key_env: string;
  custom_base_url: string;
  custom_model: string;
}

export interface ConfigSummary {
  voice: VoiceConfig;
  voice_credentials: VoiceCredentials;
  config_path?: string;
  input_mode: InputMode;
  rime_schema: string;
  llm_active_profile: string;
  semantic_enabled: boolean;
  semantic_profile: string;
  semantic_apply_mode: SemanticApplyMode;
  semantic_idle_ms: number;
  daily_max_requests: number;
  daily_max_cost_usd: number;
  onboarding_completed?: boolean;
  last_reload_error?: string;
  reload_count: number;
}

export interface RuntimeConfigPatch {
  voice?: VoiceConfig;
  voice_key?: VoiceKeyEdit;
  input_mode?: InputMode;
  llm_active_profile?: string;
  semantic_enabled?: boolean;
  semantic_apply_mode?: SemanticApplyMode;
  semantic_profile?: string;
  semantic_idle_ms?: number;
  daily_max_requests?: number;
  daily_max_cost_usd?: number;
  onboarding_completed?: boolean;
}

export type AssetInstallKind = "rime_dict" | "llama_runtime";
export type RuntimeBackend = "auto" | "vulkan" | "cpu";

export interface AssetTaskProgressDto {
  kind: AssetInstallKind;
  stage: string;
  message: string;
  downloaded_bytes: number;
  total_bytes: number;
  error?: string;
}

export interface AssetStatusDto {
  rime_shared_dir: string;
  rime_schema: string;
  rime_schema_ready: boolean;
  rime_ice_installed: boolean;
  rime_ice_dir: string;
  wanxiang_gram_installed: boolean;
  wanxiang_gram_path: string;
  llama_runtime_installed: boolean;
  llama_runtime_path?: string;
  llama_runtime_dir: string;
  active_pinyin_engine: string;
  active_task?: AssetTaskProgressDto;
}
