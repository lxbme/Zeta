import { invoke } from "@tauri-apps/api/core";
import type voiceKeyPages from "./voice-key-pages.json";
import type {
  AssetStatusDto,
  ConfigSummary,
  DaemonStatus,
  DoctorReport,
  DownloadMirror,
  InputDevices,
  LlmProfileDto,
  LlmProfileUpsert,
  LocalBackendMode,
  MemoryEntryDto,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  RuntimeConfigPatch,
  StatsSnapshot,
  ThemeConfig,
  VoiceConfig,
  VoiceCredentials,
  VoiceKeyEdit,
} from "./types";

export interface PersonalKey {
  text: string;
  lang: "chinese" | "english";
  reading: string[];
}

export type PersonalCommand =
  | { action: "list"; cursor?: string | null; limit?: number }
  | { action: "collect" | "forget"; key: PersonalKey }
  | { action: "clear" }
  | { action: "pause"; paused: boolean }
  | { action: "status"; retry_save?: boolean };

export interface PersonalReply {
  result: "ok" | "saved" | "pending" | "unsaved" | "already_retained" |
    "stale" | "invalid" | "rejected" | "unavailable";
  status: {
    visible: string;
    saved: string;
    pending_writes: number;
    pending_mining: number;
    tab_enabled: boolean;
    rime_active: boolean;
    rime_skipped: number;
    paused: boolean;
    read_only: boolean;
    save_error: boolean;
  } | null;
  entries: Array<{
    key: PersonalKey;
    explicit: number;
    ordinary: number;
    retained: boolean;
    legacy: boolean;
    mined: boolean;
  }>;
  next: string | null;
}

const mockVoiceCredentials: VoiceCredentials = { openrouter: "shared" };
let mockVoice: ConfigSummary["voice"] = {
  bailian: { workspace: "", region: "cn-beijing", model: "qwen-audio-3.1-asr-flash-streaming", smoothing: false },
  doubao_delay: "medium", doubao_smoothing: false,
  enabled: false, hotkey: "Ctrl+Alt+Space", mode: "hold", active_profile: "openrouter",
  auto_commit: true, max_duration_secs: 120, timeout_secs: 60,
  openrouter_model: "qwen/qwen-audio-3.1-asr-flash", api_key_env: "OPENROUTER_API_KEY",
  custom_base_url: "http://127.0.0.1:8000/v1", custom_model: "Qwen/Qwen3-ASR-1.7B",
};

export const THEME_PRESETS: Record<string, ThemeConfig> = {
  "macos-light": {
    preset: "macos-light",
    font_family: "PingFang SC, SF Pro Text, Noto Sans CJK SC, Sans",
    font_size: 14,
    badge_font_size: 11,
    background: "#fffffffa",
    border_color: "#d4d4d8cc",
    border_width: 0.85,
    border_radius: 11,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 4,
    padding_y: 4,
    item_gap: 6,
    text_color: "#3a3a3c",
    muted_color: "#8e8e93",
    accent_color: "#5085fb",
    accent_text_color: "#ffffff",
    semantic_accent_color: "#28cd41",
    privacy_accent_color: "#ff3b30",
    keycap_bg: "#0000000a",
    keycap_border: "#0000001a",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
  "macos-dark": {
    preset: "macos-dark",
    font_family: "PingFang SC, SF Pro Text, Noto Sans CJK SC, Sans",
    font_size: 14,
    badge_font_size: 11,
    background: "#262629f2",
    border_color: "#ffffff22",
    border_width: 0.85,
    border_radius: 11,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 4,
    padding_y: 4,
    item_gap: 6,
    text_color: "#f2f2f7",
    muted_color: "#8e8e93",
    accent_color: "#5085fb",
    accent_text_color: "#ffffff",
    semantic_accent_color: "#30d158",
    privacy_accent_color: "#ff453a",
    keycap_bg: "#ffffff14",
    keycap_border: "#ffffff24",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
  "catppuccin-mocha": {
    preset: "catppuccin-mocha",
    font_family: "Noto Sans CJK SC, Sans",
    font_size: 13,
    badge_font_size: 10.5,
    background: "#1e1e2ef0",
    border_color: "#45475acc",
    border_width: 1,
    border_radius: 10,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 12,
    padding_y: 6.5,
    item_gap: 10,
    text_color: "#cdd6f4",
    muted_color: "#9399b2",
    accent_color: "#89b4fa",
    accent_text_color: "#11111b",
    semantic_accent_color: "#a6e3a1",
    privacy_accent_color: "#f38ba8",
    keycap_bg: "#313244e8",
    keycap_border: "#585b70cc",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
  "catppuccin-latte": {
    preset: "catppuccin-latte",
    font_family: "Noto Sans CJK SC, Sans",
    font_size: 13,
    badge_font_size: 10.5,
    background: "#eff1f5f2",
    border_color: "#bcc0ccdd",
    border_width: 1,
    border_radius: 10,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 12,
    padding_y: 6.5,
    item_gap: 10,
    text_color: "#4c4f69",
    muted_color: "#7c7f93",
    accent_color: "#1e66f5",
    accent_text_color: "#ffffff",
    semantic_accent_color: "#40a02b",
    privacy_accent_color: "#d20f39",
    keycap_bg: "#dce0e8e6",
    keycap_border: "#9ca0b099",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
  "tokyo-night": {
    preset: "tokyo-night",
    font_family: "Noto Sans CJK SC, Sans",
    font_size: 13,
    badge_font_size: 10.5,
    background: "#1a1b26f0",
    border_color: "#414868cc",
    border_width: 1,
    border_radius: 10,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 12,
    padding_y: 6.5,
    item_gap: 10,
    text_color: "#c0caf5",
    muted_color: "#7aa2f7b0",
    accent_color: "#7aa2f7",
    accent_text_color: "#15161e",
    semantic_accent_color: "#9ece6a",
    privacy_accent_color: "#f7768e",
    keycap_bg: "#292e42e6",
    keycap_border: "#565f89aa",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
  "minimal-light": {
    preset: "minimal-light",
    font_family: "Noto Sans CJK SC, Sans",
    font_size: 13,
    badge_font_size: 10.5,
    background: "#ffffffef",
    border_color: "#d4d4d8dd",
    border_width: 1,
    border_radius: 12,
    shadow: true,
    show_shortcut_hints: true,
    tab_picker_layout: "bar",
    padding_x: 13,
    padding_y: 7,
    item_gap: 10,
    text_color: "#18181b",
    muted_color: "#71717a",
    accent_color: "#2563eb",
    accent_text_color: "#ffffff",
    semantic_accent_color: "#16a34a",
    privacy_accent_color: "#e11d48",
    keycap_bg: "#f4f4f5ee",
    keycap_border: "#d4d4d8cc",
    hint_timeout_ms: 3200,
    semantic_hint_timeout_ms: 6500,
  },
};

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// Browser preview state fallback (only used when running `pnpm dev` outside Tauri)
let mockTheme: ThemeConfig = { ...THEME_PRESETS["catppuccin-mocha"] };
let mockWords = "# Zeta 自定义中英文热词（每行一个，保存后自动热重载）\nHyprland\nZetaEngine\nOpenRouter\n";
let mockStatus: DaemonStatus = {
  op: "status",
  protocol_version: 1,
  active_sessions: 2,
  window_tracker: "hyprland",
  hyprland_class: "com.t3tools.T3Code",
  hyprland_title: "Zeta",
  pinyin_engine: "librime",
  llm_profile: "local_qwen3_1_7b",
  input_mode: "stream_replace",
  semantic_enabled: true,
  semantic_apply_mode: "suggest",
  cloud_budget_tripped: false,
};

let mockSemanticProfile = "openrouter_qwen3_235b";
let mockSemanticIdleMs = 700;
let mockDailyMaxRequests = 1500;
let mockDailyMaxCostUsd = 0.5;
let mockProfiles: LlmProfileDto[] = [
  {
    name: "local_qwen3_1_7b",
    kind: "ollama",
    base_url: "http://127.0.0.1:11434",
    model: "qwen3:1.7b",
    has_api_key: false,
    api_key_env_present: false,
    is_local: true,
    timeout_ms: 800,
  },
  {
    name: "openrouter_qwen3_235b",
    kind: "openai_compat",
    base_url: "https://openrouter.ai/api/v1",
    model: "qwen/qwen3-235b-a22b-2507",
    has_api_key: false,
    api_key_env: "OPENROUTER_API_KEY",
    api_key_env_present: true,
    is_local: false,
    timeout_ms: 3500,
  },
];

export const api = {
  async getStatus(): Promise<DaemonStatus> {
    if (isTauriRuntime()) return invoke<DaemonStatus>("get_status");
    return mockStatus;
  },

  async getStats(): Promise<StatsSnapshot> {
    if (isTauriRuntime()) return invoke<StatsSnapshot>("get_stats");
    return {
      uptime_secs: 3820,
      day_key: new Date().toISOString().slice(0, 10),
      total_keystrokes: 1842,
      l0_passthrough: 1621,
      l1_sync_evals: 221,
      l1_latency_p50_us: 48,
      l1_latency_p99_us: 89,
      stream_replaces: 184,
      tab_picks: 19,
      undo_flips: 4,
      l2_requests: 37,
      l2_errors: 0,
      l2_latency_p50_ms: 33,
      l2_latency_p99_ms: 52,
      semantic_triggers: 64,
      semantic_suggestions: 12,
      semantic_accepts: 10,
      semantic_auto_applies: 0,
      semantic_ignores: 2,
      semantic_undos: 0,
      semantic_errors: 0,
      semantic_latency_p50_ms: 1180,
      semantic_latency_p99_ms: 1820,
      privacy_password_blocks: 18,
      privacy_app_blocks: 7,
      privacy_secret_blocks: 2,
      cloud_daily_requests: 64,
      cloud_daily_prompt_tokens: 33280,
      cloud_daily_completion_tokens: 312,
      cloud_daily_estimated_cost_usd: 0.0024,
      cloud_budget_tripped: false,
      daily_max_requests: 1500,
      daily_max_cost_usd: 0.5,
    };
  },

  async resetStats(): Promise<void> {
    if (isTauriRuntime()) return invoke("reset_stats");
  },

  async getDoctor(): Promise<DoctorReport> {
    if (isTauriRuntime()) return invoke<DoctorReport>("get_doctor");
    return {
      ok: true,
      protocol_version: 1,
      daemon_version: "0.3.1",
      checks: [
        { id: "config", title: "Configuration & Hot Reload", status: "ok", detail: "Valid (StreamReplace, rime_ice)" },
        { id: "pinyin", title: "Pinyin Engine (librime)", status: "ok", detail: "engine=librime, schema=rime_ice" },
        { id: "grammar", title: "N-gram Language Model", status: "ok", detail: "wanxiang-lts-zh-hans.gram present" },
        { id: "llm_fast", title: "Fast-Path L2 LLM", status: "ok", detail: "local_qwen3_1_7b — reachable (2ms)" },
        { id: "semantic_verifier", title: "Async Semantic Verifier", status: "ok", detail: "openrouter_qwen3_235b — reachable (1180ms)" },
      ],
    };
  },

  async reloadConfig(): Promise<void> {
    if (isTauriRuntime()) await invoke("reload_config");
  },

  async getConfig(): Promise<ConfigSummary> {
    if (isTauriRuntime()) return invoke<ConfigSummary>("get_config");
    return {
      voice: mockVoice,
      voice_credentials: { ...mockVoiceCredentials },
      config_path: "~/.config/zeta/config.toml",
      input_mode: mockStatus.input_mode,
      rime_schema: "rime_ice",
      llm_active_profile: mockStatus.llm_profile,
      semantic_enabled: mockStatus.semantic_enabled,
      semantic_profile: mockSemanticProfile,
      semantic_apply_mode: mockStatus.semantic_apply_mode,
      semantic_idle_ms: mockSemanticIdleMs,
      daily_max_requests: mockDailyMaxRequests,
      daily_max_cost_usd: mockDailyMaxCostUsd,
      reload_count: 1,
    };
  },

  async updateRuntimeConfig(patch: RuntimeConfigPatch, persist = true): Promise<ConfigSummary> {
    if (isTauriRuntime()) {
      return invoke<ConfigSummary>("update_runtime_config", { patch, persist });
    }
    if (patch.voice) mockVoice = patch.voice;
    if (patch.voice_key) mockVoiceCredentials[patch.voice_key.provider] = patch.voice_key.key ? "saved" : "missing";
    if (patch.input_mode) mockStatus = { ...mockStatus, input_mode: patch.input_mode };
    if (patch.semantic_enabled !== undefined) mockStatus = { ...mockStatus, semantic_enabled: patch.semantic_enabled };
    if (patch.semantic_apply_mode) mockStatus = { ...mockStatus, semantic_apply_mode: patch.semantic_apply_mode };
    if (patch.semantic_profile) mockSemanticProfile = patch.semantic_profile;
    if (patch.semantic_idle_ms !== undefined) mockSemanticIdleMs = patch.semantic_idle_ms;
    if (patch.daily_max_requests !== undefined) mockDailyMaxRequests = patch.daily_max_requests;
    if (patch.daily_max_cost_usd !== undefined) mockDailyMaxCostUsd = patch.daily_max_cost_usd;
    return this.getConfig();
  },

  async getModels(): Promise<ModelsOverviewDto> {
    if (isTauriRuntime()) return invoke<ModelsOverviewDto>("get_models");
    return {
      active_profile: mockStatus.llm_profile,
      system_ram_gb: 16,
      mirror: "hf_mirror",
      server_bin_found: false,
      sidecar_state: "stopped",
      idle_sleep_secs: 900,
      available_profiles: mockProfiles.map((p) => p.name),
      profiles: mockProfiles,
      semantic_enabled: mockStatus.semantic_enabled,
      semantic_profile: mockSemanticProfile,
      semantic_apply_mode: mockStatus.semantic_apply_mode,
      semantic_idle_ms: mockSemanticIdleMs,
      daily_max_requests: mockDailyMaxRequests,
      daily_max_cost_usd: mockDailyMaxCostUsd,
      models: [
        {
          entry: {
            id: "qwen3-1.7b-q4",
            display_name: "Qwen3 1.7B (Q4_K_M)",
            filename: "Qwen3-1.7B-Q4_K_M.gguf",
            size_mb: 1056,
            min_ram_gb: 8,
            tier: "standard",
            description: "推荐：Apple Silicon / 独显 / 现代核显，~20-35ms，中英混排极准",
            hf_repo: "unsloth/Qwen3-1.7B-GGUF",
            hf_file: "Qwen3-1.7B-Q4_K_M.gguf",
            recommended: true,
          },
          installed: false,
          local_path: "~/.local/share/zeta/models/Qwen3-1.7B-Q4_K_M.gguf",
          file_size_bytes: 0,
          active: false,
        },
        {
          entry: {
            id: "qwen3-0.6b-q4",
            display_name: "Qwen3 0.6B (Q4_K_M)",
            filename: "Qwen3-0.6B-Q4_K_M.gguf",
            size_mb: 378,
            min_ram_gb: 4,
            tier: "lite",
            description: "轻量：轻薄本 / 纯 CPU / 核显流畅运行，仅占 ~650MB 内存",
            hf_repo: "unsloth/Qwen3-0.6B-GGUF",
            hf_file: "Qwen3-0.6B-Q4_K_M.gguf",
            recommended: false,
          },
          installed: false,
          local_path: "~/.local/share/zeta/models/Qwen3-0.6B-Q4_K_M.gguf",
          file_size_bytes: 0,
          active: false,
        },
        {
          entry: {
            id: "qwen2.5-0.5b-q4",
            display_name: "Qwen2.5 0.5B Instruct (Q4_K_M)",
            filename: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
            size_mb: 398,
            min_ram_gb: 4,
            tier: "ultra_lite",
            description: "极速：超低延迟纯 CPU 兜底模型，体积 <400MB",
            hf_repo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF",
            hf_file: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
            recommended: false,
          },
          installed: false,
          local_path: "~/.local/share/zeta/models/qwen2.5-0.5b-instruct-q4_k_m.gguf",
          file_size_bytes: 0,
          active: false,
        },
      ],
    };
  },

  async downloadModel(modelId: string, mirror: DownloadMirror): Promise<string> {
    if (isTauriRuntime()) return invoke<string>("download_model", { modelId, mirror });
    return `https://hf-mirror.com/mock/${modelId}`;
  },

  async selectLocalBackend(
    mode: LocalBackendMode,
    modelId?: string,
    ollamaProfile?: string,
    persist = true
  ): Promise<ModelsOverviewDto> {
    if (isTauriRuntime()) {
      return invoke<ModelsOverviewDto>("select_local_backend", {
        mode,
        modelId,
        ollamaProfile,
        persist,
      });
    }
    mockStatus = {
      ...mockStatus,
      llm_profile: mode === "managed_local" ? "managed_local" : mode === "disabled" ? "disabled" : ollamaProfile || "local_qwen3_1_7b",
    };
    return this.getModels();
  },

  async upsertLlmProfile(
    profile: LlmProfileUpsert,
    persist = true
  ): Promise<ModelsOverviewDto> {
    if (isTauriRuntime()) {
      return invoke<ModelsOverviewDto>("upsert_llm_profile", { profile, persist });
    }
    const existing = mockProfiles.find((p) => p.name === profile.name);
    const hasKey =
      profile.api_key === undefined
        ? Boolean(existing?.has_api_key)
        : profile.api_key.trim().length > 0;
    const next: LlmProfileDto = {
      name: profile.name,
      kind: profile.kind,
      base_url: profile.base_url,
      model: profile.model,
      has_api_key: hasKey,
      api_key_masked: hasKey ? "sk-mock••••1234" : undefined,
      api_key_env: profile.api_key_env || undefined,
      api_key_env_present: Boolean(profile.api_key_env),
      is_local: profile.is_local,
      timeout_ms: profile.timeout_ms,
    };
    mockProfiles = [...mockProfiles.filter((p) => p.name !== profile.name), next].sort((a, b) =>
      a.name.localeCompare(b.name)
    );
    return this.getModels();
  },

  async deleteLlmProfile(name: string, persist = true): Promise<ModelsOverviewDto> {
    if (isTauriRuntime()) {
      return invoke<ModelsOverviewDto>("delete_llm_profile", { name, persist });
    }
    if (mockStatus.llm_profile === name || (mockStatus.semantic_enabled && mockSemanticProfile === name)) {
      throw new Error("节点正在使用");
    }
    if (mockSemanticProfile === name) mockSemanticProfile = "disabled";
    mockProfiles = mockProfiles.filter((p) => p.name !== name);
    return this.getModels();
  },

  async listVoiceInputs(): Promise<InputDevices | null> {
    if (isTauriRuntime()) return invoke("list_voice_inputs");
    return {
      default_id: "builtin",
      devices: [{ id: "builtin", label: "内置麦克风" }, { id: "usb", label: "USB 麦克风" }],
    };
  },

  async openVoiceKeyPage(page: keyof typeof voiceKeyPages): Promise<void> {
    await invoke("open_voice_key_page", { page });
  },

  async probeVoice(config: VoiceConfig, key?: VoiceKeyEdit): Promise<ProfileProbeResult> {
    if (isTauriRuntime()) return invoke("probe_voice", { config, key: key ?? null });
    return { name: config.active_profile, ok: true, detail: "已连接（模拟）", latency_ms: 120 };
  },

  async probeLlmProfile(name: string): Promise<ProfileProbeResult> {
    if (isTauriRuntime()) {
      return invoke<ProfileProbeResult>("probe_llm_profile", { name });
    }
    return { name, ok: true, detail: "reachable (120ms, mock)", latency_ms: 120 };
  },

  async getTheme(): Promise<ThemeConfig> {
    if (isTauriRuntime()) return invoke<ThemeConfig>("get_theme");
    return mockTheme;
  },

  async updateTheme(theme: ThemeConfig, persist = true): Promise<ThemeConfig> {
    if (isTauriRuntime()) return invoke<ThemeConfig>("update_theme", { theme, persist });
    mockTheme = theme;
    return mockTheme;
  },

  async personal(command: PersonalCommand): Promise<PersonalReply> {
    if (!isTauriRuntime()) throw new Error("个人词库需要桌面服务");
    return invoke<PersonalReply>("personal", { command });
  },

  async listMemory(limit = 60): Promise<MemoryEntryDto[]> {
    if (isTauriRuntime()) return invoke<MemoryEntryDto[]>("list_memory", { limit });
    return [
      { app_category: "chat_writing", sub_mode: "bilingual_auto", raw_input: "yuyi", preferred_text: "语义", preferred_lang: "chinese", count: 2, updated_at: Math.floor(Date.now() / 1000) },
      { app_category: "chat_writing", sub_mode: "bilingual_auto", raw_input: "he", preferred_text: "he", preferred_lang: "english", count: 1, updated_at: Math.floor(Date.now() / 1000) - 3600 },
    ];
  },

  async forgetMemory(raw: string): Promise<number> {
    if (isTauriRuntime()) return invoke<number>("forget_memory", { raw });
    return 1;
  },

  async clearMemory(): Promise<number> {
    if (isTauriRuntime()) return invoke<number>("clear_memory");
    return 2;
  },

  async getUserWords(): Promise<[string, string]> {
    if (isTauriRuntime()) return invoke<[string, string]>("get_user_words");
    return ["~/.config/zeta/user_words.txt", mockWords];
  },

  async saveUserWords(content: string): Promise<[string, string]> {
    if (isTauriRuntime()) return invoke<[string, string]>("save_user_words", { content });
    mockWords = content;
    return ["~/.config/zeta/user_words.txt", mockWords];
  },

  async getAssets(): Promise<AssetStatusDto> {
    if (isTauriRuntime()) return invoke<AssetStatusDto>("get_assets");
    return {
      rime_shared_dir: "~/.local/share/zeta/rime-ice",
      rime_schema: "rime_ice",
      rime_schema_ready: true,
      rime_ice_installed: true,
      rime_ice_dir: "~/.local/share/zeta/rime-ice",
      wanxiang_gram_installed: true,
      wanxiang_gram_path: "~/.local/share/zeta/rime-ice/wanxiang-lts-zh-hans.gram",
      llama_runtime_installed: false,
      llama_runtime_dir: "~/.local/share/zeta/runtime/llama.cpp",
      active_pinyin_engine: "librime",
    };
  },

  async installRimeDict(includeWanxiang = true, mirror?: DownloadMirror): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("install_rime_dict", {
        includeWanxiang,
        mirror: mirror ?? null,
      });
    }
    return "~/.local/share/zeta/rime-ice";
  },

  async installLlamaRuntime(backend: RuntimeBackend = "auto"): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("install_llama_runtime", { backend });
    }
    return "~/.local/share/zeta/runtime/llama.cpp";
  },
};
