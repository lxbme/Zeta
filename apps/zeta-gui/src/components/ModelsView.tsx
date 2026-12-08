import { useEffect, useState } from "react";
import {
  Check,
  CheckCircle2,
  Download,
  Eye,
  EyeOff,
  Loader2,
  Pencil,
  Plus,
  Sparkles,
  Trash2,
  Wifi,
  X,
  XCircle,
} from "lucide-react";
import type {
  AssetStatusDto,
  ConfigSummary,
  DownloadMirror,
  LlmProfileDto,
  LlmProfileUpsert,
  LlmProviderKind,
  LocalBackendMode,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  RuntimeConfigPatch,
  SemanticApplyMode,
} from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  models: ModelsOverviewDto | null;
  config: ConfigSummary | null;
  assets: AssetStatusDto | null;
  mirror: DownloadMirror;
  onMirrorChange: (mirror: DownloadMirror) => void;
  onSelectBackend: (mode: LocalBackendMode, modelId?: string, ollamaProfile?: string) => void;
  onDownload: (modelId: string) => void;
  onInstallRuntime: (backend?: RuntimeBackend) => Promise<void>;
  onUpdateRuntime: (patch: RuntimeConfigPatch, message?: string) => Promise<void>;
  onUpsertProfile: (
    profile: LlmProfileUpsert,
    bindTarget?: "semantic" | "fast"
  ) => Promise<boolean>;
  onDeleteProfile: (name: string) => Promise<void>;
  onProbeProfile: (name: string) => Promise<ProfileProbeResult | null>;
}

interface ProviderPreset {
  id: string;
  label: string;
  name: string;
  kind: LlmProviderKind;
  base_url: string;
  model: string;
  api_key_env: string;
  timeout_ms: number;
  is_local: boolean;
}

const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "openrouter",
    label: "OpenRouter",
    name: "openrouter_cloud",
    kind: "openai_compat",
    base_url: "https://openrouter.ai/api/v1",
    model: "qwen/qwen3-235b-a22b-2507",
    api_key_env: "OPENROUTER_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    name: "deepseek_cloud",
    kind: "openai_compat",
    base_url: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    api_key_env: "DEEPSEEK_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "dashscope",
    label: "阿里云百炼",
    name: "dashscope_qwen",
    kind: "openai_compat",
    base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    model: "qwen-plus",
    api_key_env: "DASHSCOPE_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "siliconflow",
    label: "SiliconFlow",
    name: "siliconflow_cloud",
    kind: "openai_compat",
    base_url: "https://api.siliconflow.cn/v1",
    model: "Qwen/Qwen3-32B",
    api_key_env: "SILICONFLOW_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "openai",
    label: "OpenAI",
    name: "openai_cloud",
    kind: "openai_compat",
    base_url: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
    api_key_env: "OPENAI_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "ollama",
    label: "本地 Ollama",
    name: "local_ollama",
    kind: "ollama",
    base_url: "http://127.0.0.1:11434",
    model: "qwen3:1.7b",
    api_key_env: "",
    timeout_ms: 800,
    is_local: true,
  },
];

interface ProfileFormState {
  isNew: boolean;
  name: string;
  kind: LlmProviderKind;
  base_url: string;
  model: string;
  api_key_input: string;
  clear_api_key: boolean;
  existing_key_masked?: string;
  api_key_env: string;
  timeout_ms: string;
  is_local: boolean;
}

function emptyFormFromPreset(p: ProviderPreset): ProfileFormState {
  return {
    isNew: true,
    name: p.name,
    kind: p.kind,
    base_url: p.base_url,
    model: p.model,
    api_key_input: "",
    clear_api_key: false,
    existing_key_masked: undefined,
    api_key_env: p.api_key_env,
    timeout_ms: String(p.timeout_ms),
    is_local: p.is_local,
  };
}

function formFromProfile(p: LlmProfileDto): ProfileFormState {
  return {
    isNew: false,
    name: p.name,
    kind: p.kind,
    base_url: p.base_url,
    model: p.model,
    api_key_input: "",
    clear_api_key: false,
    existing_key_masked: p.api_key_masked,
    api_key_env: p.api_key_env ?? "",
    timeout_ms: String(p.timeout_ms),
    is_local: p.is_local,
  };
}

function kindLabel(kind: LlmProviderKind): string {
  switch (kind) {
    case "openai_compat":
      return "OpenAI 兼容";
    case "ollama":
      return "Ollama";
    case "local_llamacpp":
      return "llama.cpp";
  }
}

function credentialBadge(p: LlmProfileDto): { text: string; tone: "ok" | "warn" | "muted" } {
  if (p.has_api_key) {
    return { text: `Key ${p.api_key_masked ?? "已保存"}`, tone: "ok" };
  }
  if (p.api_key_env) {
    return p.api_key_env_present
      ? { text: `Env ${p.api_key_env} 已就绪`, tone: "ok" }
      : { text: `Env ${p.api_key_env} 未设置`, tone: "warn" };
  }
  if (p.is_local || p.kind !== "openai_compat") {
    return { text: "本地免密", tone: "muted" };
  }
  return { text: "未配置密钥", tone: "warn" };
}

function sidecarText(state?: string): { label: string; dot: string } {
  switch (state) {
    case "running":
      return { label: "运行中", dot: "bg-emerald-400" };
    case "starting":
      return { label: "启动中", dot: "bg-[#3b82f6]" };
    case "sleeping":
      return { label: "空闲休眠（已释放内存）", dot: "bg-zinc-400" };
    case "missing_binary":
      return { label: "未检测到 llama-server", dot: "bg-amber-400" };
    case "missing_model":
      return { label: "尚未下载模型", dot: "bg-amber-400" };
    case "error":
      return { label: "启动异常", dot: "bg-red-400" };
    default:
      return { label: "待机", dot: "bg-zinc-500" };
  }
}

export function ModelsView({
  models,
  config,
  assets,
  mirror,
  onMirrorChange,
  onSelectBackend,
  onDownload,
  onInstallRuntime,
  onUpdateRuntime,
  onUpsertProfile,
  onDeleteProfile,
  onProbeProfile,
}: Props) {
  const activeProfile = models?.active_profile ?? config?.llm_active_profile ?? "";
  const activeBackend: LocalBackendMode =
    activeProfile === "managed_local"
      ? "managed_local"
      : activeProfile === "disabled"
        ? "disabled"
        : "external_ollama";

  const profiles: LlmProfileDto[] = models?.profiles ?? [];
  const activeDownload = models?.active_download;
  const sysRam = models?.system_ram_gb ?? 0;
  const sidecar = sidecarText(models?.sidecar_state);

  const semanticEnabled = models?.semantic_enabled ?? config?.semantic_enabled ?? false;
  const semanticApplyMode = models?.semantic_apply_mode ?? config?.semantic_apply_mode ?? "suggest";
  const semanticProfileName = models?.semantic_profile ?? config?.semantic_profile ?? "";
  const semanticMode: "off" | SemanticApplyMode = !semanticEnabled
    ? "off"
    : semanticApplyMode === "auto_apply"
      ? "auto_apply"
      : "suggest";

  const semanticProfile = profiles.find((p) => p.name === semanticProfileName);

  // L3 policy / budget form state
  const liveIdleMs = models?.semantic_idle_ms ?? config?.semantic_idle_ms ?? 700;
  const liveMaxReq = models?.daily_max_requests ?? config?.daily_max_requests ?? 1500;
  const liveMaxCost = models?.daily_max_cost_usd ?? config?.daily_max_cost_usd ?? 0.5;

  const [idleMsInput, setIdleMsInput] = useState(String(liveIdleMs));
  const [maxReqInput, setMaxReqInput] = useState(String(liveMaxReq));
  const [maxCostInput, setMaxCostInput] = useState(String(liveMaxCost));
  const [savingL3Policy, setSavingL3Policy] = useState(false);

  useEffect(() => {
    setIdleMsInput(String(liveIdleMs));
    setMaxReqInput(String(liveMaxReq));
    setMaxCostInput(String(liveMaxCost));
  }, [liveIdleMs, liveMaxReq, liveMaxCost]);

  const l3PolicyDirty =
    Number(idleMsInput) !== liveIdleMs ||
    Number(maxReqInput) !== liveMaxReq ||
    Math.abs(Number(maxCostInput) - liveMaxCost) > 1e-6;

  // Profile editor state
  const [editor, setEditor] = useState<ProfileFormState | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [savingProfile, setSavingProfile] = useState(false);

  // Connectivity probe state per profile
  const [probingName, setProbingName] = useState<string | null>(null);
  const [probeResults, setProbeResults] = useState<Record<string, ProfileProbeResult>>({});

  const handleBackendSwitch = (mode: LocalBackendMode) => {
    if (mode === "external_ollama") {
      const localPreferred =
        profiles.find((p) => p.is_local || p.kind === "ollama")?.name ?? profiles[0]?.name;
      onSelectBackend(mode, undefined, localPreferred || "local_qwen3_1_7b");
    } else if (mode === "managed_local") {
      const installed = models?.models.find((m) => m.installed);
      onSelectBackend(mode, installed?.entry.id ?? "qwen3-1.7b-q4");
    } else {
      onSelectBackend("disabled");
    }
  };

  const handleSemanticModeChange = async (mode: "off" | SemanticApplyMode) => {
    if (mode === "off") {
      await onUpdateRuntime({ semantic_enabled: false }, "已关闭 L3 语境纠错");
    } else {
      const patch: RuntimeConfigPatch = {
        semantic_enabled: true,
        semantic_apply_mode: mode,
      };
      if (!semanticProfile && profiles.length > 0) {
        const cloudFirst = profiles.find((p) => !p.is_local) ?? profiles[0];
        patch.semantic_profile = cloudFirst.name;
      }
      await onUpdateRuntime(
        patch,
        mode === "suggest" ? "L3 语境纠错已设为轻提示模式" : "L3 语境纠错已设为停顿自动回改"
      );
    }
  };

  const handleSaveL3Policy = async () => {
    const idle = Math.max(200, Math.min(5000, Math.round(Number(idleMsInput) || 700)));
    const req = Math.max(0, Math.round(Number(maxReqInput) || 0));
    const cost = Math.max(0, Number(maxCostInput) || 0);
    setSavingL3Policy(true);
    try {
      await onUpdateRuntime(
        {
          semantic_idle_ms: idle,
          daily_max_requests: req,
          daily_max_cost_usd: cost,
        },
        "L3 触发延迟与每日预算已保存"
      );
    } finally {
      setSavingL3Policy(false);
    }
  };

  const openNewProfile = (preset = PROVIDER_PRESETS[0]) => {
    setShowKey(false);
    let uniqueName = preset.name;
    let idx = 2;
    while (profiles.some((p) => p.name === uniqueName)) {
      uniqueName = `${preset.name}_${idx}`;
      idx += 1;
    }
    setEditor({ ...emptyFormFromPreset(preset), name: uniqueName });
  };

  const openEditProfile = (profile: LlmProfileDto) => {
    setShowKey(false);
    setEditor(formFromProfile(profile));
  };

  const handleApplyPresetToEditor = (preset: ProviderPreset) => {
    if (!editor) return;
    setEditor((curr) => {
      if (!curr) return null;
      let nextName = curr.name;
      if (curr.isNew) {
        nextName = preset.name;
        let idx = 2;
        while (profiles.some((p) => p.name === nextName)) {
          nextName = `${preset.name}_${idx}`;
          idx += 1;
        }
      }
      return {
        ...curr,
        name: nextName,
        kind: preset.kind,
        base_url: preset.base_url,
        model: preset.model,
        api_key_env: preset.api_key_env,
        timeout_ms: String(preset.timeout_ms),
        is_local: preset.is_local,
      };
    });
  };

  const handleSaveEditor = async (bindTarget?: "semantic" | "fast") => {
    if (!editor) return;
    setSavingProfile(true);
    try {
      const apiKeyPayload: string | undefined = editor.clear_api_key
        ? ""
        : editor.api_key_input.trim().length > 0
          ? editor.api_key_input.trim()
          : undefined;
      const payload: LlmProfileUpsert = {
        name: editor.name.trim(),
        kind: editor.kind,
        base_url: editor.base_url.trim(),
        model: editor.model.trim(),
        api_key: apiKeyPayload,
        api_key_env: editor.api_key_env.trim() || undefined,
        is_local: editor.is_local,
        timeout_ms: Math.max(100, Math.min(30000, Math.round(Number(editor.timeout_ms) || 2500))),
      };
      const ok = await onUpsertProfile(payload, bindTarget);
      if (ok) {
        setEditor(null);
      }
    } finally {
      setSavingProfile(false);
    }
  };

  const handleProbe = async (name: string) => {
    setProbingName(name);
    try {
      const res = await onProbeProfile(name);
      if (res) {
        setProbeResults((prev) => ({ ...prev, [name]: res }));
      }
    } finally {
      setProbingName(null);
    }
  };

  const semanticCred = semanticProfile ? credentialBadge(semanticProfile) : null;
  const semanticProbe = semanticProfile ? probeResults[semanticProfile.name] : undefined;

  return (
    <div className="mx-auto max-w-[760px] space-y-6 px-7 py-6">
      {/* ===================================================================
          Section 1: L3 Cloud / High-Intelligence Semantic Verifier
         =================================================================== */}
      <SettingsSection
        title="L3 语境纠错（云端大模型）"
        action={
          <Button
            size="xs"
            variant="outline"
            onClick={() =>
              semanticProfile ? openEditProfile(semanticProfile) : openNewProfile(PROVIDER_PRESETS[0])
            }
          >
            <Pencil className="h-3 w-3" />
            {semanticProfile ? "编辑当前 L3 节点" : "新增云端节点"}
          </Button>
        }
      >
        <SettingsGroup>
          <SettingsRow
            title="语境校验模式"
            description={
              semanticMode === "suggest"
                ? "停顿后异步复核整句同音错字，在光标旁展示轻量建议，按 Alt+↵ 采纳。"
                : semanticMode === "auto_apply"
                  ? "高置信度错字在停顿后无感回改，随时可按 Alt+⌫ 撤回。"
                  : "已关闭 L3 异步语境纠错，不向云端发送任何上下文。"
            }
          >
            <Tabs
              value={semanticMode}
              onValueChange={(v) => void handleSemanticModeChange(v as "off" | SemanticApplyMode)}
            >
              <TabsList>
                <TabsTrigger value="suggest">轻提示</TabsTrigger>
                <TabsTrigger value="auto_apply">自动回改</TabsTrigger>
                <TabsTrigger value="off">关闭</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>

          <SettingsRow
            title="绑定云端 / 语境节点"
            description="支持 OpenRouter、DeepSeek、OpenAI、百炼、SiliconFlow 或任意 OpenAI 兼容端点"
          >
            <div className="flex items-center gap-2">
              <select
                value={semanticProfileName}
                onChange={(e) =>
                  void onUpdateRuntime(
                    { semantic_profile: e.target.value },
                    `L3 语境模型已切换为 ${e.target.value}`
                  )
                }
                disabled={profiles.length === 0}
                className="h-8 max-w-[230px] rounded-[7px] border border-white/[0.1] bg-[#121214] px-2.5 font-mono text-[12px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none cursor-pointer disabled:opacity-50"
              >
                {profiles.length === 0 && <option value="">请先添加节点</option>}
                {profiles.map((p) => (
                  <option key={p.name} value={p.name} className="bg-[#19191c] text-[#ececee]">
                    {p.name} ({p.model})
                  </option>
                ))}
              </select>
              {semanticProfile && (
                <Button
                  size="xs"
                  variant="outline"
                  disabled={probingName === semanticProfile.name}
                  onClick={() => void handleProbe(semanticProfile.name)}
                >
                  {probingName === semanticProfile.name ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <Wifi className="h-3 w-3" />
                  )}
                  测试
                </Button>
              )}
            </div>
          </SettingsRow>

          {semanticProfile && (
            <div className="px-4 py-3 bg-white/[0.015] space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-[12px]">
                <div className="flex flex-wrap items-center gap-2 min-w-0">
                  <Badge variant="info">{kindLabel(semanticProfile.kind)}</Badge>
                  <span className="font-mono text-[#ececee] truncate">{semanticProfile.model}</span>
                  <span className="font-mono text-[11px] text-[#757580]">
                    {semanticProfile.timeout_ms}ms 超时
                  </span>
                </div>
                {semanticCred && (
                  <Badge
                    variant={
                      semanticCred.tone === "ok"
                        ? "success"
                        : semanticCred.tone === "warn"
                          ? "warning"
                          : "secondary"
                    }
                  >
                    {semanticCred.text}
                  </Badge>
                )}
              </div>
              <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
                <span className="font-mono text-[#8b8b96] truncate">
                  Endpoint: {semanticProfile.base_url}
                </span>
                {semanticProbe && (
                  <span
                    className={`inline-flex items-center gap-1 font-mono text-[11px] ${
                      semanticProbe.ok ? "text-emerald-400" : "text-red-400"
                    }`}
                  >
                    {semanticProbe.ok ? (
                      <CheckCircle2 className="h-3 w-3 shrink-0" />
                    ) : (
                      <XCircle className="h-3 w-3 shrink-0" />
                    )}
                    <span className="truncate max-w-[320px]">{semanticProbe.detail}</span>
                  </span>
                )}
              </div>
            </div>
          )}

          {/* L3 Trigger Delay & Cloud Daily Budget */}
          <div className="px-4 py-3.5 space-y-3">
            <div className="flex items-center justify-between gap-3">
              <div>
                <div className="text-[13px] font-medium text-[#ececee]">触发停顿与每日配额</div>
                <div className="mt-0.5 text-[12px] text-[#8b8b96]">
                  超出每日上限后自动熔断，保护账单安全（填 0 表示不限制）
                </div>
              </div>
              <Button
                size="xs"
                variant={l3PolicyDirty ? "default" : "secondary"}
                disabled={!l3PolicyDirty || savingL3Policy}
                onClick={() => void handleSaveL3Policy()}
              >
                {savingL3Policy ? <Loader2 className="h-3 w-3 animate-spin" /> : "保存策略"}
              </Button>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <label className="space-y-1">
                <span className="block text-[11.5px] text-[#8b8b96]">停顿触发延迟 (ms)</span>
                <Input
                  type="number"
                  min={200}
                  max={5000}
                  step={50}
                  value={idleMsInput}
                  onChange={(e) => setIdleMsInput(e.target.value)}
                  className="font-mono tabular-nums"
                />
              </label>
              <label className="space-y-1">
                <span className="block text-[11.5px] text-[#8b8b96]">每日请求上限 (次)</span>
                <Input
                  type="number"
                  min={0}
                  step={100}
                  value={maxReqInput}
                  onChange={(e) => setMaxReqInput(e.target.value)}
                  className="font-mono tabular-nums"
                />
              </label>
              <label className="space-y-1">
                <span className="block text-[11.5px] text-[#8b8b96]">每日预算上限 (USD)</span>
                <Input
                  type="number"
                  min={0}
                  step={0.1}
                  value={maxCostInput}
                  onChange={(e) => setMaxCostInput(e.target.value)}
                  className="font-mono tabular-nums"
                />
              </label>
            </div>
          </div>
        </SettingsGroup>
      </SettingsSection>

      {/* ===================================================================
          Section 2: Unified LLM Profiles Directory & Inline Editor
         =================================================================== */}
      <SettingsSection
        title="模型节点配置 (Endpoint / Model / Key)"
        action={
          <div className="flex items-center gap-2">
            <span className="hidden sm:inline font-mono text-[11px] text-[#757580]">
              {config?.config_path || "~/.config/zeta/config.toml"}
            </span>
            <Button size="xs" variant="default" onClick={() => openNewProfile(PROVIDER_PRESETS[0])}>
              <Plus className="h-3 w-3" />
              新增节点
            </Button>
          </div>
        }
      >
        <SettingsGroup>
          {/* Inline Create / Edit Form */}
          {editor && (
            <div className="p-4 bg-[#141417] space-y-4">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Sparkles className="h-3.5 w-3.5 text-[#3b82f6]" />
                  <span className="text-[13px] font-semibold text-white">
                    {editor.isNew ? "新增模型节点" : `编辑节点：${editor.name}`}
                  </span>
                </div>
                <Button size="xs" variant="ghost" onClick={() => setEditor(null)}>
                  <X className="h-3.5 w-3.5" />
                </Button>
              </div>

              {/* Quick Provider Templates */}
              <div className="space-y-1.5">
                <div className="text-[11.5px] text-[#8b8b96]">快速填充常用服务商模板</div>
                <div className="flex flex-wrap gap-1.5">
                  {PROVIDER_PRESETS.map((preset) => (
                    <button
                      key={preset.id}
                      type="button"
                      onClick={() => handleApplyPresetToEditor(preset)}
                      className="rounded-[6px] border border-white/[0.09] bg-white/[0.03] px-2.5 py-1 text-[11.5px] text-[#d4d4d8] transition-colors hover:border-[#3b82f6]/50 hover:bg-[#3b82f6]/10 hover:text-white cursor-pointer"
                    >
                      {preset.label}
                    </button>
                  ))}
                </div>
              </div>

              {/* Core Fields Grid */}
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <label className="space-y-1">
                  <span className="block text-[11.5px] text-[#a1a1aa]">节点 ID（配置键名）</span>
                  <Input
                    value={editor.name}
                    disabled={!editor.isNew}
                    placeholder="例如 openrouter_qwen3"
                    onChange={(e) => setEditor({ ...editor, name: e.target.value })}
                    className="font-mono"
                  />
                </label>

                <label className="space-y-1">
                  <span className="block text-[11.5px] text-[#a1a1aa]">接口协议</span>
                  <select
                    value={editor.kind}
                    onChange={(e) => {
                      const nextKind = e.target.value as LlmProviderKind;
                      setEditor({
                        ...editor,
                        kind: nextKind,
                        is_local: nextKind !== "openai_compat" ? true : editor.is_local,
                      });
                    }}
                    className="flex h-8 w-full rounded-[7px] border border-white/[0.1] bg-[#121214] px-2.5 text-[12px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none cursor-pointer"
                  >
                    <option value="openai_compat" className="bg-[#19191c]">
                      OpenAI 兼容 (OpenRouter / DeepSeek / 百炼 / 中转站)
                    </option>
                    <option value="ollama" className="bg-[#19191c]">
                      Ollama (/api/chat)
                    </option>
                    <option value="local_llamacpp" className="bg-[#19191c]">
                      llama.cpp Server (/v1)
                    </option>
                  </select>
                </label>

                <label className="space-y-1 sm:col-span-2">
                  <span className="block text-[11.5px] text-[#a1a1aa]">Endpoint URL (base_url)</span>
                  <Input
                    value={editor.base_url}
                    placeholder="https://openrouter.ai/api/v1"
                    onChange={(e) => setEditor({ ...editor, base_url: e.target.value })}
                    className="font-mono"
                  />
                </label>

                <label className="space-y-1 sm:col-span-2">
                  <span className="block text-[11.5px] text-[#a1a1aa]">模型名称 (model)</span>
                  <Input
                    value={editor.model}
                    placeholder="qwen/qwen3-235b-a22b-2507 或 deepseek-chat"
                    onChange={(e) => setEditor({ ...editor, model: e.target.value })}
                    className="font-mono"
                  />
                </label>

                {/* API Key direct input */}
                <div className="space-y-1">
                  <div className="flex items-center justify-between">
                    <span className="text-[11.5px] text-[#a1a1aa]">API Key（直填，可选）</span>
                    {editor.existing_key_masked && !editor.clear_api_key && (
                      <button
                        type="button"
                        onClick={() =>
                          setEditor({ ...editor, clear_api_key: true, api_key_input: "" })
                        }
                        className="text-[11px] text-amber-400 hover:underline cursor-pointer"
                      >
                        清除已存 Key
                      </button>
                    )}
                    {editor.clear_api_key && (
                      <button
                        type="button"
                        onClick={() => setEditor({ ...editor, clear_api_key: false })}
                        className="text-[11px] text-[#3b82f6] hover:underline cursor-pointer"
                      >
                        撤销清除
                      </button>
                    )}
                  </div>
                  <div className="relative">
                    <Input
                      type={showKey ? "text" : "password"}
                      value={editor.api_key_input}
                      placeholder={
                        editor.clear_api_key
                          ? "保存后将清除直填密钥"
                          : editor.existing_key_masked
                            ? `留空保留 ${editor.existing_key_masked}`
                            : "sk-..."
                      }
                      onChange={(e) =>
                        setEditor({
                          ...editor,
                          api_key_input: e.target.value,
                          clear_api_key: false,
                        })
                      }
                      className="pr-8 font-mono"
                    />
                    <button
                      type="button"
                      onClick={() => setShowKey((v) => !v)}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-[#757580] hover:text-[#ececee] cursor-pointer"
                      title={showKey ? "隐藏" : "显示"}
                    >
                      {showKey ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
                    </button>
                  </div>
                </div>

                {/* API Key Env Var */}
                <label className="space-y-1">
                  <span className="block text-[11.5px] text-[#a1a1aa]">
                    或读取环境变量 (api_key_env)
                  </span>
                  <Input
                    value={editor.api_key_env}
                    placeholder="例如 OPENROUTER_API_KEY"
                    onChange={(e) => setEditor({ ...editor, api_key_env: e.target.value })}
                    className="font-mono"
                  />
                </label>

                <label className="space-y-1">
                  <span className="block text-[11.5px] text-[#a1a1aa]">请求超时 (ms)</span>
                  <Input
                    type="number"
                    min={100}
                    max={30000}
                    step={100}
                    value={editor.timeout_ms}
                    onChange={(e) => setEditor({ ...editor, timeout_ms: e.target.value })}
                    className="font-mono tabular-nums"
                  />
                </label>

                <label className="flex items-center gap-2.5 self-end h-8 px-2.5 rounded-[7px] border border-white/[0.08] bg-[#121214] cursor-pointer">
                  <input
                    type="checkbox"
                    checked={editor.is_local}
                    onChange={(e) => setEditor({ ...editor, is_local: e.target.checked })}
                    className="accent-[#3b82f6] h-3.5 w-3.5"
                  />
                  <span className="text-[12px] text-[#d4d4d8]">
                    本地 / 内网节点（不计入云端费用）
                  </span>
                </label>
              </div>

              <div className="flex flex-wrap items-center justify-end gap-2 pt-1 border-t border-white/[0.06]">
                <Button size="xs" variant="ghost" onClick={() => setEditor(null)}>
                  取消
                </Button>
                <Button
                  size="xs"
                  variant="outline"
                  disabled={savingProfile}
                  onClick={() => void handleSaveEditor()}
                >
                  {savingProfile ? <Loader2 className="h-3 w-3 animate-spin" /> : "仅保存节点"}
                </Button>
                <Button
                  size="xs"
                  variant="default"
                  disabled={savingProfile}
                  onClick={() => void handleSaveEditor("semantic")}
                >
                  {savingProfile ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    "保存并设为 L3 语境模型"
                  )}
                </Button>
              </div>
            </div>
          )}

          {/* Profile List */}
          {profiles.length === 0 ? (
            <div className="px-4 py-8 text-center text-[12px] text-[#8b8b96]">
              尚未配置任何外部或云端节点，点击右上角「新增节点」即可开始。
            </div>
          ) : (
            profiles.map((p) => {
              const isL2 = activeProfile === p.name;
              const isL3 = semanticProfileName === p.name;
              const inUse = isL2 || (semanticEnabled && isL3);
              const cred = credentialBadge(p);
              const probe = probeResults[p.name];

              return (
                <div
                  key={p.name}
                  className="flex flex-col gap-2.5 px-4 py-3 sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono text-[13px] font-medium text-[#ececee]">
                        {p.name}
                      </span>
                      <Badge variant="secondary">{kindLabel(p.kind)}</Badge>
                      {isL2 && <Badge variant="info">L2 快路径</Badge>}
                      {isL3 && (
                        <Badge variant={semanticEnabled ? "success" : "secondary"}>
                          {semanticEnabled ? "L3 语境纠错" : "L3 绑定(已关)"}
                        </Badge>
                      )}
                      <Badge
                        variant={
                          cred.tone === "ok"
                            ? "success"
                            : cred.tone === "warn"
                              ? "warning"
                              : "secondary"
                        }
                      >
                        {cred.text}
                      </Badge>
                    </div>
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 font-mono text-[11.5px] text-[#8b8b96]">
                      <span className="text-[#c4c4cc]">{p.model}</span>
                      <span className="truncate max-w-[340px]">{p.base_url}</span>
                      <span className="text-[#6d6d78]">{p.timeout_ms}ms</span>
                    </div>
                    {probe && (
                      <div
                        className={`flex items-center gap-1 font-mono text-[11px] ${
                          probe.ok ? "text-emerald-400" : "text-red-400"
                        }`}
                      >
                        {probe.ok ? (
                          <CheckCircle2 className="h-3 w-3 shrink-0" />
                        ) : (
                          <XCircle className="h-3 w-3 shrink-0" />
                        )}
                        <span className="truncate">{probe.detail}</span>
                      </div>
                    )}
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0">
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={probingName === p.name}
                      onClick={() => void handleProbe(p.name)}
                      title="测试接口连通性"
                    >
                      {probingName === p.name ? (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      ) : (
                        <Wifi className="h-3 w-3" />
                      )}
                      测试
                    </Button>
                    {!isL3 && (
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() =>
                          void onUpdateRuntime(
                            { semantic_profile: p.name },
                            `已将 ${p.name} 设为 L3 语境模型`
                          )
                        }
                      >
                        设为 L3
                      </Button>
                    )}
                    <Button
                      size="xs"
                      variant="outline"
                      onClick={() => openEditProfile(p)}
                      title="编辑节点参数"
                    >
                      <Pencil className="h-3 w-3" />
                      编辑
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={inUse}
                      onClick={() => void onDeleteProfile(p.name)}
                      title={inUse ? "正在使用中，请先切换后再删除" : "删除节点"}
                      className="text-[#8b8b96] hover:text-red-400"
                    >
                      <Trash2 className="h-3 w-3" />
                    </Button>
                  </div>
                </div>
              );
            })
          )}
        </SettingsGroup>
      </SettingsSection>

      {/* ===================================================================
          Section 3: L2 Fast-Path Engine (Local Sidecar / External / Offline)
         =================================================================== */}
      <SettingsSection title="L2 快路径引擎（实时选词 / 中英混排）">
        <SettingsGroup>
          <SettingsRow
            title="运行方式"
            description={
              activeBackend === "managed_local"
                ? "Zeta 自动拉起本地小模型，完全离线且闲置自动释放内存。"
                : activeBackend === "external_ollama"
                  ? "使用下方选中的本地 Ollama 或外部推理节点参与毫秒级重排。"
                  : "仅使用本地 Rime 拼音引擎与词库，微秒级响应、零显存/内存开销。"
            }
          >
            <Tabs
              value={activeBackend}
              onValueChange={(v) => handleBackendSwitch(v as LocalBackendMode)}
            >
              <TabsList>
                <TabsTrigger value="managed_local">内置托管</TabsTrigger>
                <TabsTrigger value="external_ollama">外部节点</TabsTrigger>
                <TabsTrigger value="disabled">纯离线</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>

          {activeBackend === "managed_local" && (
            <>
              <SettingsRow
                title="运行环境 (llama-server)"
                description={
                  models?.server_bin_found
                    ? models.server_bin_path
                    : assets?.active_task?.kind === "llama_runtime"
                      ? assets.active_task.message
                      : "未检测到 llama-server，可一键拉取官方预编译运行时（自动适配 Vulkan/CPU）"
                }
              >
                {models?.server_bin_found ? (
                  <span className="flex items-center gap-1.5 text-[12px] text-[#a1a1aa]">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                    已就绪
                  </span>
                ) : (
                  <Button
                    size="xs"
                    disabled={
                      assets?.active_task?.kind === "llama_runtime" &&
                      (assets.active_task.stage === "downloading" ||
                        assets.active_task.stage === "extracting" ||
                        assets.active_task.stage === "resolving")
                    }
                    onClick={() => onInstallRuntime("auto")}
                  >
                    {assets?.active_task?.kind === "llama_runtime" &&
                    (assets.active_task.stage === "downloading" ||
                      assets.active_task.stage === "extracting" ||
                      assets.active_task.stage === "resolving") ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Download className="h-3 w-3" />
                    )}
                    一键安装运行时
                  </Button>
                )}
              </SettingsRow>

              <SettingsRow
                title="托管服务状态"
                description={`本机内存 ${sysRam} GB · 闲置 ${Math.round((models?.idle_sleep_secs ?? 900) / 60)} 分钟自动休眠`}
              >
                <div className="flex items-center gap-2 text-[12px] text-[#d4d4d8]">
                  <span className={`h-1.5 w-1.5 rounded-full ${sidecar.dot}`} />
                  <span>{sidecar.label}</span>
                  {models?.sidecar_port && (
                    <span className="font-mono text-[11px] text-[#757580]">
                      :{models.sidecar_port}
                    </span>
                  )}
                </div>
              </SettingsRow>

              <SettingsRow
                title="模型下载源"
                description="支持断点续传；中国大陆环境建议使用 hf-mirror"
              >
                <Tabs value={mirror} onValueChange={(v) => onMirrorChange(v as DownloadMirror)}>
                  <TabsList>
                    <TabsTrigger value="hf_mirror">hf-mirror</TabsTrigger>
                    <TabsTrigger value="hugging_face">HuggingFace</TabsTrigger>
                    <TabsTrigger value="auto">自动</TabsTrigger>
                  </TabsList>
                </Tabs>
              </SettingsRow>
            </>
          )}

          {activeBackend === "external_ollama" && (
            <SettingsRow
              title="L2 绑定节点"
              description="建议选用本机 Ollama / llama.cpp 等低延迟小模型节点，避免拖慢打字"
            >
              <div className="flex items-center gap-2">
                <select
                  value={activeProfile}
                  onChange={(e) =>
                    onSelectBackend("external_ollama", undefined, e.target.value)
                  }
                  className="h-8 max-w-[230px] rounded-[7px] border border-white/[0.1] bg-[#121214] px-2.5 font-mono text-[12px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none cursor-pointer"
                >
                  {profiles.map((p) => (
                    <option key={p.name} value={p.name} className="bg-[#19191c] text-[#ececee]">
                      {p.name} ({p.model})
                    </option>
                  ))}
                </select>
                {profiles.some((p) => p.name === activeProfile) && (
                  <Check className="h-4 w-4 text-[#3b82f6]" />
                )}
              </div>
            </SettingsRow>
          )}
        </SettingsGroup>
      </SettingsSection>

      {/* Built-in GGUF Model Catalog when Managed Local is selected */}
      {activeBackend === "managed_local" && (
        <SettingsSection
          title="内置本地模型目录 (GGUF)"
          action={
            models?.sidecar_error ? (
              <span className="text-[11.5px] text-red-400">{models.sidecar_error}</span>
            ) : (
              <span className="text-[11.5px] text-[#757580]">下载完成后点击启用即可</span>
            )
          }
        >
          <SettingsGroup>
            {(models?.models ?? []).map((item) => {
              const isDownloading =
                activeDownload?.model_id === item.entry.id &&
                activeDownload.status === "downloading";
              const dlPct =
                isDownloading && activeDownload.total_bytes > 0
                  ? Math.min(
                      100,
                      Math.round(
                        (activeDownload.downloaded_bytes / activeDownload.total_bytes) * 100
                      )
                    )
                  : 0;
              const sizeStr =
                item.entry.size_mb >= 1000
                  ? `${(item.entry.size_mb / 1024).toFixed(2)} GB`
                  : `${item.entry.size_mb} MB`;

              return (
                <SettingsRow
                  key={item.entry.id}
                  title={
                    <span className="flex flex-wrap items-center gap-2">
                      <span>{item.entry.display_name}</span>
                      {item.entry.recommended && <Badge variant="info">推荐</Badge>}
                      {item.active && <Badge variant="success">当前使用</Badge>}
                      {!item.active && item.installed && <Badge variant="secondary">已下载</Badge>}
                    </span>
                  }
                  description={
                    <span>
                      {item.entry.description}
                      <span className="ml-2 font-mono text-[11px] text-[#70707a] tabular-nums">
                        {sizeStr} · ≥{item.entry.min_ram_gb}GB RAM
                      </span>
                    </span>
                  }
                >
                  {isDownloading ? (
                    <div className="w-36 space-y-1">
                      <div className="flex items-center justify-between text-[11px] text-[#a1a1aa] tabular-nums">
                        <span className="flex items-center gap-1">
                          <Loader2 className="h-3 w-3 animate-spin" />
                          下载中
                        </span>
                        <span className="font-mono">{dlPct}%</span>
                      </div>
                      <div className="h-1 w-full overflow-hidden rounded-full bg-white/[0.1]">
                        <div
                          className="h-full bg-[#3b82f6] transition-all"
                          style={{ width: `${Math.max(dlPct, 3)}%` }}
                        />
                      </div>
                    </div>
                  ) : item.installed ? (
                    <Button
                      size="xs"
                      variant={item.active ? "secondary" : "default"}
                      disabled={item.active}
                      onClick={() => onSelectBackend("managed_local", item.entry.id)}
                    >
                      {item.active ? "使用中" : "启用"}
                    </Button>
                  ) : (
                    <Button
                      size="xs"
                      variant={item.entry.recommended ? "default" : "outline"}
                      onClick={() => onDownload(item.entry.id)}
                    >
                      <Download className="h-3 w-3" />
                      下载
                    </Button>
                  )}
                </SettingsRow>
              );
            })}
          </SettingsGroup>
        </SettingsSection>
      )}
    </div>
  );
}
