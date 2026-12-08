import { useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  BookOpen,
  Check,
  CheckCircle2,
  Cloud,
  Cpu,
  Download,
  Keyboard,
  Loader2,
  Palette,
  Sparkles,
  WifiOff,
  X,
} from "lucide-react";
import { THEME_PRESETS } from "../api";
import type {
  AssetStatusDto,
  DaemonStatus,
  DownloadMirror,
  LlmProfileUpsert,
  LocalBackendMode,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  ThemeConfig,
} from "../types";
import { Button } from "./ui/button";
import { Input } from "./ui/input";

interface Props {
  status: DaemonStatus | null;
  assets: AssetStatusDto | null;
  models: ModelsOverviewDto | null;
  theme: ThemeConfig;
  mirror: DownloadMirror;
  onInstallRimeDict: (includeWanxiang: boolean) => Promise<void>;
  onInstallLlamaRuntime: (backend: RuntimeBackend) => Promise<void>;
  onDownloadModel: (modelId: string) => Promise<void>;
  onSelectBackend: (mode: LocalBackendMode, modelId?: string, ollamaProfile?: string) => Promise<void>;
  onUpsertProfile: (profile: LlmProfileUpsert, bindTarget?: "semantic" | "fast") => Promise<boolean>;
  onProbeProfile: (name: string) => Promise<ProfileProbeResult | null>;
  onApplyThemePreset: (presetKey: string) => Promise<void>;
  onComplete: () => Promise<void>;
}

type AiChoice = "managed" | "api" | "offline";

const QUICK_API_PRESETS = [
  {
    id: "openrouter",
    label: "OpenRouter (推荐 L3 语境)",
    name: "openrouter_qwen3_235b",
    kind: "openai_compat" as const,
    base_url: "https://openrouter.ai/api/v1",
    model: "qwen/qwen3-235b-a22b-2507",
    is_local: false,
    timeout_ms: 3500,
    bind: "semantic" as const,
  },
  {
    id: "deepseek",
    label: "DeepSeek API",
    name: "deepseek_chat",
    kind: "openai_compat" as const,
    base_url: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    is_local: false,
    timeout_ms: 3500,
    bind: "semantic" as const,
  },
  {
    id: "ollama",
    label: "本地 Ollama (qwen3:1.7b)",
    name: "local_ollama",
    kind: "ollama" as const,
    base_url: "http://127.0.0.1:11434",
    model: "qwen3:1.7b",
    is_local: true,
    timeout_ms: 800,
    bind: "fast" as const,
  },
];

const THEME_LABELS: Record<string, string> = {
  "macos-light": "macOS 浅色",
  "macos-dark": "macOS 深色",
  "catppuccin-mocha": "Catppuccin Mocha",
  "catppuccin-latte": "Catppuccin Latte",
  "tokyo-night": "Tokyo Night",
  "minimal-light": "极简浅色",
};

function formatMb(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function OnboardingWizard({
  status,
  assets,
  models,
  theme,
  mirror,
  onInstallRimeDict,
  onInstallLlamaRuntime,
  onDownloadModel,
  onSelectBackend,
  onUpsertProfile,
  onProbeProfile,
  onApplyThemePreset,
  onComplete,
}: Props) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [aiChoice, setAiChoice] = useState<AiChoice>("managed");
  const [selectedModelId, setSelectedModelId] = useState<string>("qwen3-1.7b-q4");
  const [apiPresetId, setApiPresetId] = useState<string>("openrouter");
  const [apiKey, setApiKey] = useState<string>("");
  const [apiBaseUrl, setApiBaseUrl] = useState<string>(QUICK_API_PRESETS[0].base_url);
  const [apiModel, setApiModel] = useState<string>(QUICK_API_PRESETS[0].model);
  const [savingApi, setSavingApi] = useState(false);
  const [probeMsg, setProbeMsg] = useState<string | null>(null);
  const [finishing, setFinishing] = useState(false);

  const activeTask = assets?.active_task;
  const taskRunning =
    activeTask?.stage === "downloading" ||
    activeTask?.stage === "extracting" ||
    activeTask?.stage === "resolving";
  const dictTaskActive = activeTask?.kind === "rime_dict";
  const runtimeTaskActive = activeTask?.kind === "llama_runtime";

  const modelDl = models?.active_download;
  const modelDownloading = modelDl?.status === "downloading";

  const selectedModel = models?.models.find((m) => m.entry.id === selectedModelId);
  const currentPreset =
    QUICK_API_PRESETS.find((p) => p.id === apiPresetId) ?? QUICK_API_PRESETS[0];

  const handleSelectApiPreset = (id: string) => {
    setApiPresetId(id);
    const preset = QUICK_API_PRESETS.find((p) => p.id === id);
    if (preset) {
      setApiBaseUrl(preset.base_url);
      setApiModel(preset.model);
      setProbeMsg(null);
    }
  };

  const handleSaveApiProfile = async () => {
    setSavingApi(true);
    setProbeMsg(null);
    try {
      const ok = await onUpsertProfile(
        {
          name: currentPreset.name,
          kind: currentPreset.kind,
          base_url: apiBaseUrl.trim(),
          model: apiModel.trim(),
          api_key: currentPreset.is_local ? undefined : apiKey.trim() || undefined,
          is_local: currentPreset.is_local,
          timeout_ms: currentPreset.timeout_ms,
        },
        currentPreset.bind
      );
      if (ok) {
        const res = await onProbeProfile(currentPreset.name);
        setProbeMsg(
          res?.ok
            ? `连接成功 (${res.latency_ms}ms)`
            : `已保存，但连通性测试失败：${res?.detail ?? "请检查网络或 API Key"}`
        );
      }
    } finally {
      setSavingApi(false);
    }
  };

  const handleFinish = async () => {
    setFinishing(true);
    try {
      if (aiChoice === "offline") {
        await onSelectBackend("disabled");
      }
      await onComplete();
    } finally {
      setFinishing(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-sm">
      <div className="flex w-full max-w-[680px] flex-col overflow-hidden rounded-[14px] border border-white/[0.1] bg-[#141418] shadow-2xl">
        {/* Top Bar */}
        <div className="flex items-center justify-between border-b border-white/[0.07] px-6 py-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-7 w-7 items-center justify-center rounded-[7px] bg-[#5085fb]/15 text-[#7aa2ff]">
              <Sparkles className="h-4 w-4" />
            </div>
            <div>
              <h2 className="text-[14px] font-semibold text-white">欢迎使用 Zeta 输入法</h2>
              <p className="text-[11.5px] text-[#8e8e98]">
                3 步完成词库、AI 模型与外观配置（随时可在设置中调整）
              </p>
            </div>
          </div>
          <Button size="xs" variant="ghost" onClick={onComplete}>
            <X className="h-3.5 w-3.5" />
            跳过引导
          </Button>
        </div>

        {/* Step Indicator */}
        <div className="grid grid-cols-3 border-b border-white/[0.06] bg-[#111114] px-6 py-2.5 text-[12px]">
          {[
            { num: 1 as const, label: "1. 词库与环境", icon: BookOpen },
            { num: 2 as const, label: "2. AI 推理模型", icon: Cpu },
            { num: 3 as const, label: "3. 外观与快捷键", icon: Palette },
          ].map(({ num, label, icon: Icon }) => {
            const active = step === num;
            const done = step > num;
            return (
              <button
                key={num}
                onClick={() => setStep(num)}
                className={`flex items-center justify-center gap-1.5 rounded-[6px] py-1 transition-colors ${
                  active
                    ? "bg-white/[0.07] font-medium text-white"
                    : done
                      ? "text-emerald-400"
                      : "text-[#6d6d78] hover:text-[#a1a1aa]"
                }`}
              >
                {done ? <Check className="h-3.5 w-3.5" /> : <Icon className="h-3.5 w-3.5" />}
                <span>{label}</span>
              </button>
            );
          })}
        </div>

        {/* Step Body */}
        <div className="max-h-[65vh] overflow-y-auto px-6 py-5 space-y-4">
          {step === 1 && (
            <>
              <div className="grid grid-cols-2 gap-3">
                <div className="rounded-[10px] border border-white/[0.08] bg-[#19191f] p-3.5">
                  <div className="flex items-center justify-between text-[12px] text-[#a1a1aa]">
                    <span>守护进程 & 窗口感知</span>
                    <span className="flex items-center gap-1 text-emerald-400">
                      <CheckCircle2 className="h-3.5 w-3.5" />
                      在线
                    </span>
                  </div>
                  <div className="mt-1.5 font-mono text-[12px] text-white">
                    {status ? `${status.window_tracker} · ${status.pinyin_engine}` : "连接中..."}
                  </div>
                </div>
                <div className="rounded-[10px] border border-white/[0.08] bg-[#19191f] p-3.5">
                  <div className="flex items-center justify-between text-[12px] text-[#a1a1aa]">
                    <span>中文词库方案</span>
                    <span
                      className={`text-[11.5px] ${
                        assets?.rime_ice_installed ? "text-emerald-400" : "text-amber-400"
                      }`}
                    >
                      {assets?.rime_ice_installed ? "雾凇拼音已就绪" : "建议安装雾凇拼音"}
                    </span>
                  </div>
                  <div className="mt-1.5 truncate font-mono text-[12px] text-white">
                    {assets?.rime_schema || "pinyin_simp"}
                    {assets?.wanxiang_gram_installed ? " + 万象模型" : ""}
                  </div>
                </div>
              </div>

              <div className="rounded-[10px] border border-white/[0.08] bg-[#19191f] p-4 space-y-3">
                <div className="flex items-start justify-between gap-4">
                  <div>
                    <h3 className="text-[13px] font-medium text-white">
                      雾凇拼音 (rime-ice) + 万象语言模型
                    </h3>
                    <p className="mt-1 text-[12px] text-[#8e8e98]">
                      显著提升长句首选准确率与现代词汇覆盖（下载至{" "}
                      <span className="font-mono text-[#b4b4be]">
                        {assets?.rime_ice_dir || "~/.local/share/zeta/rime-ice"}
                      </span>
                      ）。Arch 用户也可直接安装 <span className="font-mono text-[#b4b4be]">rime-ice-git</span>。
                    </p>
                  </div>
                  <Button
                    size="sm"
                    disabled={taskRunning}
                    onClick={() => onInstallRimeDict(true)}
                  >
                    {taskRunning && dictTaskActive ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Download className="h-3.5 w-3.5" />
                    )}
                    {assets?.rime_ice_installed && assets?.wanxiang_gram_installed
                      ? "重新拉取更新"
                      : "一键拉取词库"}
                  </Button>
                </div>

                {dictTaskActive && activeTask && (
                  <div className="rounded-[8px] border border-white/[0.06] bg-[#121216] p-3 text-[12px]">
                    <div className="flex items-center justify-between text-[#d4d4d8]">
                      <span>{activeTask.message}</span>
                      {activeTask.total_bytes > 0 && (
                        <span className="font-mono text-[11px] text-[#8e8e98]">
                          {formatMb(activeTask.downloaded_bytes)} / {formatMb(activeTask.total_bytes)}
                        </span>
                      )}
                    </div>
                    {activeTask.total_bytes > 0 && (
                      <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-white/[0.08]">
                        <div
                          className="h-full bg-[#5085fb] transition-all"
                          style={{
                            width: `${Math.min(
                              100,
                              Math.round((activeTask.downloaded_bytes / activeTask.total_bytes) * 100)
                            )}%`,
                          }}
                        />
                      </div>
                    )}
                    {activeTask.error && (
                      <p className="mt-1.5 text-[11.5px] text-red-400">{activeTask.error}</p>
                    )}
                  </div>
                )}
              </div>
            </>
          )}

          {step === 2 && (
            <>
              <div className="grid grid-cols-3 gap-2.5">
                {[
                  {
                    id: "managed" as const,
                    title: "本机托管小模型",
                    desc: "内置 llama-server + Qwen3，离线零隐私外泄",
                    icon: Cpu,
                  },
                  {
                    id: "api" as const,
                    title: "Ollama / 云端 API",
                    desc: "接入已有本地 Ollama 或 OpenRouter / DeepSeek",
                    icon: Cloud,
                  },
                  {
                    id: "offline" as const,
                    title: "暂不启用 AI",
                    desc: "纯 L0+L1 极速离线，零下载立即可用",
                    icon: WifiOff,
                  },
                ].map(({ id, title, desc, icon: Icon }) => {
                  const selected = aiChoice === id;
                  return (
                    <button
                      key={id}
                      onClick={() => setAiChoice(id)}
                      className={`flex flex-col items-start rounded-[10px] border p-3.5 text-left transition-colors ${
                        selected
                          ? "border-[#5085fb] bg-[#5085fb]/10"
                          : "border-white/[0.08] bg-[#19191f] hover:border-white/[0.16]"
                      }`}
                    >
                      <Icon
                        className={`h-4 w-4 ${selected ? "text-[#7aa2ff]" : "text-[#8e8e98]"}`}
                      />
                      <div className="mt-2 text-[12.5px] font-medium text-white">{title}</div>
                      <div className="mt-1 text-[11px] leading-relaxed text-[#8e8e98]">{desc}</div>
                    </button>
                  );
                })}
              </div>

              {aiChoice === "managed" && (
                <div className="space-y-3 rounded-[10px] border border-white/[0.08] bg-[#19191f] p-4">
                  <div className="flex items-center justify-between gap-3">
                    <div>
                      <div className="text-[12.5px] font-medium text-white">
                        ① 推理运行时 (llama-server)
                      </div>
                      <div className="text-[11.5px] text-[#8e8e98]">
                        {models?.server_bin_found
                          ? `已就绪：${models.server_bin_path}`
                          : "将自动从 llama.cpp 官方发布拉取（自动匹配 Vulkan/CPU）"}
                      </div>
                    </div>
                    {models?.server_bin_found ? (
                      <span className="flex items-center gap-1 text-[12px] text-emerald-400">
                        <CheckCircle2 className="h-3.5 w-3.5" />
                        已安装
                      </span>
                    ) : (
                      <Button
                        size="xs"
                        disabled={taskRunning}
                        onClick={() => onInstallLlamaRuntime("auto")}
                      >
                        {taskRunning && runtimeTaskActive ? (
                          <Loader2 className="h-3 w-3 animate-spin" />
                        ) : (
                          <Download className="h-3 w-3" />
                        )}
                        一键安装运行时
                      </Button>
                    )}
                  </div>

                  {runtimeTaskActive && activeTask && (
                    <div className="rounded-[8px] border border-white/[0.06] bg-[#121216] p-2.5 text-[11.5px] text-[#d4d4d8]">
                      <div className="flex items-center justify-between">
                        <span>{activeTask.message}</span>
                        {activeTask.total_bytes > 0 && (
                          <span className="font-mono text-[#8e8e98]">
                            {formatMb(activeTask.downloaded_bytes)} /{" "}
                            {formatMb(activeTask.total_bytes)}
                          </span>
                        )}
                      </div>
                      {activeTask.error && (
                        <div className="mt-1 text-red-400">{activeTask.error}</div>
                      )}
                    </div>
                  )}

                  <div className="border-t border-white/[0.06] pt-3">
                    <div className="flex items-center justify-between gap-3">
                      <div>
                        <div className="text-[12.5px] font-medium text-white">
                          ② 选择本地小模型（镜像：{mirror === "hf_mirror" ? "hf-mirror 国内镜像" : "HuggingFace"}）
                        </div>
                        <div className="mt-2 flex flex-wrap gap-2">
                          {(models?.models ?? []).map((m) => (
                            <button
                              key={m.entry.id}
                              onClick={() => setSelectedModelId(m.entry.id)}
                              className={`rounded-[7px] border px-2.5 py-1.5 text-[11.5px] transition-colors ${
                                selectedModelId === m.entry.id
                                  ? "border-[#5085fb] bg-[#5085fb]/15 text-white"
                                  : "border-white/[0.08] bg-[#141418] text-[#a1a1aa]"
                              }`}
                            >
                              {m.entry.display_name} · {m.entry.size_mb}MB
                              {m.installed ? " ✓" : ""}
                            </button>
                          ))}
                        </div>
                      </div>
                    </div>
                    <div className="mt-3 flex items-center justify-between gap-2">
                      <span className="text-[11.5px] text-[#8e8e98]">
                        {selectedModel?.entry.description}
                      </span>
                      {selectedModel?.installed ? (
                        <Button
                          size="xs"
                          onClick={() => onSelectBackend("managed_local", selectedModelId)}
                        >
                          立即启用
                        </Button>
                      ) : (
                        <Button
                          size="xs"
                          disabled={modelDownloading}
                          onClick={() => onDownloadModel(selectedModelId)}
                        >
                          {modelDownloading ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <Download className="h-3 w-3" />
                          )}
                          下载模型
                        </Button>
                      )}
                    </div>
                    {modelDownloading && modelDl && (
                      <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-white/[0.08]">
                        <div
                          className="h-full bg-[#5085fb] transition-all"
                          style={{
                            width: `${
                              modelDl.total_bytes > 0
                                ? Math.min(
                                    100,
                                    Math.round((modelDl.downloaded_bytes / modelDl.total_bytes) * 100)
                                  )
                                : 10
                            }%`,
                          }}
                        />
                      </div>
                    )}
                  </div>
                </div>
              )}

              {aiChoice === "api" && (
                <div className="space-y-3 rounded-[10px] border border-white/[0.08] bg-[#19191f] p-4">
                  <div className="flex flex-wrap gap-1.5">
                    {QUICK_API_PRESETS.map((p) => (
                      <button
                        key={p.id}
                        onClick={() => handleSelectApiPreset(p.id)}
                        className={`rounded-[6px] border px-2.5 py-1 text-[11.5px] ${
                          apiPresetId === p.id
                            ? "border-[#5085fb] bg-[#5085fb]/15 text-white"
                            : "border-white/[0.08] bg-[#141418] text-[#a1a1aa]"
                        }`}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                  <div className="grid grid-cols-2 gap-2.5">
                    <div>
                      <label className="mb-1 block text-[11px] text-[#8e8e98]">Base URL</label>
                      <Input value={apiBaseUrl} onChange={(e) => setApiBaseUrl(e.target.value)} />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11px] text-[#8e8e98]">Model ID</label>
                      <Input value={apiModel} onChange={(e) => setApiModel(e.target.value)} />
                    </div>
                  </div>
                  {!currentPreset.is_local && (
                    <div>
                      <label className="mb-1 block text-[11px] text-[#8e8e98]">
                        API Key（留空则自动读取环境变量）
                      </label>
                      <Input
                        type="password"
                        placeholder="sk-..."
                        value={apiKey}
                        onChange={(e) => setApiKey(e.target.value)}
                      />
                    </div>
                  )}
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11.5px] text-[#a1a1aa]">{probeMsg ?? ""}</span>
                    <Button size="xs" disabled={savingApi} onClick={handleSaveApiProfile}>
                      {savingApi && <Loader2 className="h-3 w-3 animate-spin" />}
                      保存并测试连接
                    </Button>
                  </div>
                </div>
              )}

              {aiChoice === "offline" && (
                <div className="rounded-[10px] border border-white/[0.08] bg-[#19191f] p-4 text-[12px] text-[#a1a1aa]">
                  纯离线模式下，Zeta 仅使用本地 L0 代码/终端自动直通 + L1 Rime 混合拼音引擎，响应低于
                  1ms，完全不访问网络。随时可以在「AI 模型」页开启本地或云端模型。
                </div>
              )}
            </>
          )}

          {step === 3 && (
            <>
              <div className="space-y-2.5">
                <div className="text-[12.5px] font-medium text-white">选择悬浮胶囊主题</div>
                <div className="grid grid-cols-3 gap-2.5">
                  {Object.entries(THEME_PRESETS).map(([key, preset]) => {
                    const active = theme.preset === key;
                    return (
                      <button
                        key={key}
                        onClick={() => onApplyThemePreset(key)}
                        className={`rounded-[10px] border p-3 text-left transition-colors ${
                          active
                            ? "border-[#5085fb] bg-[#5085fb]/10"
                            : "border-white/[0.08] bg-[#19191f] hover:border-white/[0.16]"
                        }`}
                      >
                        <div
                          className="flex items-center gap-1.5 rounded-[7px] border px-2 py-1 text-[11px]"
                          style={{
                            background: preset.background,
                            borderColor: preset.border_color,
                            color: preset.text_color,
                          }}
                        >
                          <span
                            className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                            style={{
                              background: preset.accent_color,
                              color: preset.accent_text_color,
                            }}
                          >
                            1 你好
                          </span>
                          <span style={{ color: preset.muted_color }}>2 拟好</span>
                        </div>
                        <div className="mt-2 text-[11.5px] font-medium text-[#e4e4e7]">
                          {THEME_LABELS[key] ?? key}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="rounded-[10px] border border-white/[0.08] bg-[#19191f] p-4">
                <div className="mb-2.5 flex items-center gap-1.5 text-[12.5px] font-medium text-white">
                  <Keyboard className="h-3.5 w-3.5 text-[#7aa2ff]" />
                  <span>核心快捷键速览</span>
                </div>
                <div className="grid grid-cols-2 gap-2 text-[12px]">
                  {[
                    { key: "Space", desc: "英文字母直接上屏，空格自动转中文/中英混排" },
                    { key: "Tab", desc: "替换后展开同音候选条（支持 1-9 / 翻页）" },
                    { key: "Alt + Backspace", desc: "一键撤回为原英文并记录轻量偏好" },
                    { key: "Alt + Return", desc: "采纳悬浮语境纠错建议" },
                  ].map((item) => (
                    <div
                      key={item.key}
                      className="rounded-[7px] border border-white/[0.06] bg-[#131317] p-2.5"
                    >
                      <kbd className="rounded bg-white/[0.09] px-1.5 py-0.5 font-mono text-[11px] text-white">
                        {item.key}
                      </kbd>
                      <p className="mt-1.5 text-[11.5px] text-[#8e8e98]">{item.desc}</p>
                    </div>
                  ))}
                </div>
              </div>
            </>
          )}
        </div>

        {/* Footer Controls */}
        <div className="flex items-center justify-between border-t border-white/[0.07] bg-[#111114] px-6 py-3.5">
          <div>
            {step > 1 && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                上一步
              </Button>
            )}
          </div>
          <div className="flex items-center gap-2">
            {step < 3 ? (
              <Button size="sm" onClick={() => setStep((s) => (s === 1 ? 2 : 3))}>
                下一步
                <ArrowRight className="h-3.5 w-3.5" />
              </Button>
            ) : (
              <Button size="sm" disabled={finishing} onClick={handleFinish}>
                {finishing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Check className="h-3.5 w-3.5" />
                )}
                完成并开始使用
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
