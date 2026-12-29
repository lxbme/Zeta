import { assetTaskRunning } from "../assetTask";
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
  Moon,
  Palette,
  Sun,
  WifiOff,
  X,
} from "lucide-react";
import markInk from "../../../../brand/mark.svg";
import markWhite from "../../../../brand/logos/mark-white.svg";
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
import { DownloadProgress, formatMb } from "./DownloadProgress";

interface Props {
  status: DaemonStatus | null;
  assets: AssetStatusDto | null;
  models: ModelsOverviewDto | null;
  theme: ThemeConfig;
  mirror: DownloadMirror;
  onMirrorChange: (mirror: DownloadMirror) => void;
  appearance: "light" | "dark";
  onToggleAppearance: () => void;
  onInstallRimeDict: (includeWanxiang: boolean) => Promise<void>;
  onInstallLlamaRuntime: (backend: RuntimeBackend) => Promise<void>;
  onDownloadModel: (modelId: string) => Promise<void>;
  onSelectBackend: (mode: LocalBackendMode, modelId?: string, ollamaProfile?: string) => Promise<void>;
  onUpsertProfile: (profile: LlmProfileUpsert) => Promise<void>;
  onProbeProfile: (name: string) => Promise<ProfileProbeResult | null>;
  onApplyThemePreset: (presetKey: string) => Promise<void>;
  onComplete: (assignModels?: boolean) => Promise<void>;
}

type AiChoice = "managed" | "api" | "offline";

const QUICK_API_PRESETS = [
  {
    id: "openrouter",
    label: "OpenRouter",
    name: "openrouter_qwen3_235b",
    kind: "openai_compat" as const,
    base_url: "https://openrouter.ai/api/v1",
    model: "qwen/qwen3-235b-a22b-2507",
    is_local: false,
    timeout_ms: 3500,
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

export function OnboardingWizard({
  status,
  assets,
  models,
  theme,
  mirror,
  onMirrorChange,
  appearance,
  onToggleAppearance,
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
  const [chosenModel, setChosenModel] = useState<string>();
  const [apiPresetId, setApiPresetId] = useState<string>("openrouter");
  const [apiKey, setApiKey] = useState<string>("");
  const [apiBaseUrl, setApiBaseUrl] = useState<string>(QUICK_API_PRESETS[0].base_url);
  const [apiModel, setApiModel] = useState<string>(QUICK_API_PRESETS[0].model);
  const [savingApi, setSavingApi] = useState(false);
  const [probeMsg, setProbeMsg] = useState<string | null>(null);
  const [finishing, setFinishing] = useState(false);

  const [includeWanxiang, setIncludeWanxiang] = useState(true);
  const [startingDict, setStartingDict] = useState(false);
  const activeTask = assets?.active_task;
  const taskRunning = startingDict || assetTaskRunning(activeTask);
  const dictTaskActive = activeTask?.kind === "rime_dict";
  const installingDict = startingDict || (dictTaskActive && taskRunning);
  const installDictionary = async () => {
    setStartingDict(true);
    try {
      await onInstallRimeDict(includeWanxiang);
    } finally {
      setStartingDict(false);
    }
  };
  const runtimeTaskActive = activeTask?.kind === "llama_runtime";

  const modelDl = models?.active_download;
  const modelDownloading = modelDl?.status === "downloading";
  const selectedModelId = (modelDownloading ? modelDl.model_id : chosenModel)
    ?? modelDl?.model_id ?? models?.models.find(m => m.entry.recommended)?.entry.id;
  const downloadFailed = modelDl?.status === "failed" && modelDl.model_id === selectedModelId;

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
      await onUpsertProfile({
        name: currentPreset.name,
        kind: currentPreset.kind,
        base_url: apiBaseUrl.trim(),
        model: apiModel.trim(),
        api_key: currentPreset.is_local ? undefined : apiKey.trim() || undefined,
        is_local: currentPreset.is_local,
        timeout_ms: currentPreset.timeout_ms,
      });
      const res = await onProbeProfile(currentPreset.name);
      setProbeMsg(
        res?.ok
          ? `连接成功 (${res.latency_ms}ms)`
          : `节点已保存，测试失败：${res?.detail ?? "请检查网络或 API Key"}`
      );
    } catch (e) {
      setProbeMsg(`保存失败：${String(e)}`);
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
      await onComplete(aiChoice === "api");
    } finally {
      setFinishing(false);
    }
  };

  const isDark = appearance === "dark";
  const okText = isDark ? "text-emerald-400" : "text-emerald-600";
  const warnText = isDark ? "text-amber-400" : "text-amber-600";
  const errText = isDark ? "text-red-400" : "text-red-600";

  return (
    <div role="dialog" aria-modal="true" aria-label="首次引导向导"
      className={`fixed inset-0 z-50 flex items-center justify-center p-4 backdrop-blur-sm transition-colors ${
        isDark ? "bg-black/75" : "bg-black/25"
      }`}
    >
      <div
        className={`flex w-full max-w-[700px] flex-col overflow-hidden rounded-2xl border border-border transition-colors ${
          isDark
            ? "bg-popover text-popover-foreground shadow-[0_24px_64px_rgba(0,0,0,0.58)]"
            : "bg-background text-foreground shadow-[0_24px_64px_rgba(15,23,42,0.16)]"
        }`}
      >
        {/* Top Bar */}
        <div className="flex items-center justify-between border-b border-border/70 px-6 py-4">
          <div className="flex items-center gap-3">
            <img src={isDark ? markWhite : markInk} width={32} height={32} alt="" draggable={false} />
            <div>
              <h2 className="text-[14.5px] font-semibold tracking-tight text-foreground">
                欢迎使用 Zeta 输入法
              </h2>
              <p className="text-[12px] text-muted-foreground">
                3 步完成词库、AI 模型与外观配置（随时可在设置中调整）
              </p>
            </div>
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="xs"
              variant="outline"
              onClick={onToggleAppearance}
              title={isDark ? "切换到浅色主题" : "切换到深色主题"}
            >
              {isDark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
              {isDark ? "浅色" : "深色"}
            </Button>
            <Button size="xs" variant="ghost" disabled={installingDict} onClick={() => onComplete()}>
              <X className="h-3.5 w-3.5" />
              跳过引导
            </Button>
          </div>
        </div>

        {/* Step Indicator */}
        <div className="grid grid-cols-3 gap-1.5 border-b border-border/70 bg-sidebar px-6 py-2.5 text-[12px]">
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
                type="button"
                disabled={installingDict && !active}
                onClick={() => setStep(num)}
                className={`flex items-center justify-center gap-1.5 rounded-lg py-1.5 transition-colors ${
                  active
                    ? isDark
                      ? "border border-border/70 bg-sidebar-row-selected font-medium text-foreground"
                      : "border border-border/70 bg-background font-medium text-foreground shadow-2xs"
                    : done
                      ? `${okText} hover:bg-sidebar-row-hover`
                      : "text-muted-foreground hover:bg-sidebar-row-hover hover:text-foreground"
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
                <div className="rounded-xl border border-border/80 bg-card p-3.5">
                  <div className="flex items-center justify-between text-[12px] text-muted-foreground">
                    <span>输入服务</span>
                    <span className={`flex items-center gap-1 font-medium ${status ? okText : warnText}`}>
                      {status && <CheckCircle2 className="h-3.5 w-3.5" />}
                      {status ? "在线" : "未连接"}
                    </span>
                  </div>
                  <div className="mt-1.5 font-mono text-[12px] text-foreground">
                    {status ? `${status.window_tracker} · ${status.pinyin_engine}` : "请检查输入服务是否已启动"}
                  </div>
                </div>
                <div className="rounded-xl border border-border/80 bg-card p-3.5">
                  <div className="flex items-center justify-between text-[12px] text-muted-foreground">
                    <span>中文词库方案</span>
                    <span
                      className={`text-[11.5px] font-medium ${
                        assets?.rime_ice_installed ? okText : warnText
                      }`}
                    >
                      {assets?.rime_ice_installed ? "雾凇拼音已就绪" : "建议安装雾凇拼音"}
                    </span>
                  </div>
                  <div className="mt-1.5 truncate font-mono text-[12px] text-foreground">
                    {assets?.rime_schema_ready ? assets.rime_schema : "尚未启用拼音方案"}
                    {assets?.wanxiang_gram_installed ? " + 万象模型" : ""}
                  </div>
                </div>
              </div>

              <div className="rounded-xl border border-border/80 bg-card p-4 space-y-3">
                <div className="flex items-start justify-between gap-4">
                  <div>
                    <h3 className="text-[13px] font-medium text-foreground">
                      雾凇拼音
                    </h3>
                    <p className="mt-1 text-[12px] text-muted-foreground">
                      {assets?.rime_ice_installed
                        ? "已可离线输入。可直接进入下一步，或重新下载词库（约 17 MB）。"
                        : "词库约 17 MB。安装后自动启用，无需重启。"}
                    </p>
                    <label className="mt-2 flex items-center gap-2 text-[12px]">
                      <input
                        type="checkbox"
                        checked={includeWanxiang}
                        disabled={taskRunning}
                        onChange={(event) => setIncludeWanxiang(event.target.checked)}
                      />
                      同时安装万象语言模型（约 384 MB，帮助整句选词）
                    </label>
                    {assets?.wanxiang_gram_installed && !includeWanxiang && (
                      <p className="mt-1 text-[12px] text-muted-foreground">
                        仅安装雾凇拼音会停用当前的万象模型。
                      </p>
                    )}
                  </div>
                  <Button
                    size="sm"
                    disabled={taskRunning}
                    onClick={installDictionary}
                  >
                    {installingDict ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Download className="h-3.5 w-3.5" />
                    )}
                    {installingDict ? "安装中"
                      : dictTaskActive && activeTask.stage === "failed" ? "重试安装"
                      : !assets?.rime_ice_installed ? "一键安装"
                      : includeWanxiang && !assets.wanxiang_gram_installed ? "加装万象" : "重新安装"}
                  </Button>
                </div>

                {dictTaskActive && activeTask && (
                  <div className="rounded-lg border border-border/70 bg-muted/60 p-3 text-[12px]">
                    <div className="flex items-center justify-between text-foreground">
                      <span>{activeTask.message}</span>
                      {activeTask.total_bytes > 0 && (
                        <span className="font-mono text-[11px] text-muted-foreground">
                          {formatMb(activeTask.downloaded_bytes)} / {formatMb(activeTask.total_bytes)}
                        </span>
                      )}
                    </div>
                    {activeTask.total_bytes > 0 && (
                      <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                        <div
                          className="h-full bg-primary transition-all"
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
                      <p className={`mt-1.5 text-[11.5px] ${errText}`}>{activeTask.error}</p>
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
                      type="button"
                      onClick={() => setAiChoice(id)}
                      className={`flex flex-col items-start rounded-xl border p-3.5 text-left transition-colors ${
                        selected
                          ? "border-primary bg-sidebar-row-selected text-foreground"
                          : "border-border/80 bg-card hover:bg-sidebar-row-hover"
                      }`}
                    >
                      <Icon
                        className={`h-4 w-4 ${selected ? "text-primary" : "text-muted-foreground"}`}
                      />
                      <div className="mt-2 text-[12.5px] font-medium text-foreground">{title}</div>
                      <div className="mt-1 text-[11.5px] leading-relaxed text-muted-foreground">
                        {desc}
                      </div>
                    </button>
                  );
                })}
              </div>

              {aiChoice === "managed" && (
                <div className="space-y-3 rounded-xl border border-border/80 bg-card p-4">
                  <div className="flex items-center justify-between gap-3">
                    <div>
                      <div className="text-[12.5px] font-medium text-foreground">
                        ① 推理运行时 (llama-server)
                      </div>
                      {!models?.server_bin_found && (
                        <div className="text-[11.5px] text-muted-foreground">
                          从 llama.cpp 官方下载，自动匹配 Vulkan 或 CPU
                        </div>
                      )}
                    </div>
                    {models?.server_bin_found ? (
                      <span className={`flex shrink-0 items-center gap-1 text-[12px] font-medium ${okText}`}>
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
                        {runtimeTaskActive && activeTask.stage === "failed" ? "重试安装运行时" : "一键安装运行时"}
                      </Button>
                    )}
                  </div>

                  {runtimeTaskActive && !(activeTask.stage === "completed" && models?.server_bin_found) && (
                    <div className="rounded-lg border border-border/70 bg-muted/60 p-2.5 text-[11.5px] text-foreground">
                      {activeTask.stage === "resolving" || activeTask.stage === "downloading" ? (
                        <DownloadProgress label="运行时下载" message={activeTask.message} task={activeTask} />
                      ) : <span>{activeTask.message}</span>}
                      {activeTask.error && (
                        <div role="alert" className={`mt-1 break-all ${errText}`}>{activeTask.error}</div>
                      )}
                    </div>
                  )}

                  <div className="border-t border-border/60 pt-3">
                    <div className="flex items-center justify-between gap-3">
                      <div>
                        <div className="flex items-center justify-between gap-2 text-[12.5px] font-medium text-foreground">
                          ② 选择本地小模型
                          <select
                            aria-label="模型下载源"
                            className="rounded-md border border-border bg-background px-1.5 py-1 text-[11.5px]"
                            value={mirror}
                            disabled={modelDownloading}
                            onChange={e => onMirrorChange(e.target.value as DownloadMirror)}
                          >
                            <option value="hf_mirror">hf-mirror 国内镜像</option>
                            <option value="hugging_face">Hugging Face</option>
                            {mirror === "auto" && <option value="auto">自动</option>}
                          </select>
                        </div>
                        <div className="mt-2 flex flex-wrap gap-2">
                          {(models?.models ?? []).map((m) => (
                            <button
                              key={m.entry.id}
                              type="button"
                              disabled={modelDownloading}
                              aria-pressed={selectedModelId === m.entry.id}
                              onClick={() => setChosenModel(m.entry.id)}
                              className={`rounded-lg border px-2.5 py-1.5 text-[11.5px] transition-colors ${
                                selectedModelId === m.entry.id
                                  ? "border-primary bg-sidebar-row-selected font-medium text-foreground"
                                  : "border-border/80 bg-background text-muted-foreground hover:text-foreground"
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
                      {modelDownloading ? (
                        <DownloadProgress
                          label="模型下载"
                          message={modelDl.downloaded_bytes > 0 ? "正在下载模型" : "正在连接下载源"}
                          task={modelDl}
                        />
                      ) : downloadFailed ? (
                        <span role="alert" className={`break-all text-[11.5px] ${errText}`}>
                          下载失败 · {modelDl.error || "请检查网络或切换下载源"}
                        </span>
                      ) : (
                        <span className="text-[11.5px] text-muted-foreground">
                          {selectedModel?.entry.description}
                        </span>
                      )}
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
                          disabled={modelDownloading || !selectedModel}
                          onClick={() => selectedModel && onDownloadModel(selectedModel.entry.id)}
                        >
                          {modelDownloading ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <Download className="h-3 w-3" />
                          )}
                          {modelDownloading ? "下载中" : downloadFailed ? "重试下载" : "下载模型"}
                        </Button>
                      )}
                    </div>
                  </div>
                </div>
              )}

              {aiChoice === "api" && (
                <div className="space-y-3 rounded-xl border border-border/80 bg-card p-4">
                  <div className="flex flex-wrap gap-1.5">
                    {QUICK_API_PRESETS.map((p) => (
                      <button
                        key={p.id}
                        type="button"
                        onClick={() => handleSelectApiPreset(p.id)}
                        className={`rounded-lg border px-2.5 py-1 text-[11.5px] transition-colors ${
                          apiPresetId === p.id
                            ? "border-primary bg-sidebar-row-selected font-medium text-foreground"
                            : "border-border/80 bg-background text-muted-foreground hover:text-foreground"
                        }`}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                  <div className="grid grid-cols-2 gap-2.5">
                    <div>
                      <label className="mb-1 block text-[11.5px] text-muted-foreground">Base URL</label>
                      <Input value={apiBaseUrl} onChange={(e) => setApiBaseUrl(e.target.value)} />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11.5px] text-muted-foreground">Model ID</label>
                      <Input value={apiModel} onChange={(e) => setApiModel(e.target.value)} />
                    </div>
                  </div>
                  {!currentPreset.is_local && (
                    <div>
                      <label className="mb-1 block text-[11.5px] text-muted-foreground">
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
                    <span className="text-[11.5px] text-muted-foreground">{probeMsg ?? ""}</span>
                    <Button size="xs" disabled={savingApi} onClick={handleSaveApiProfile}>
                      {savingApi && <Loader2 className="h-3 w-3 animate-spin" />}
                      保存并测试连接
                    </Button>
                  </div>
                </div>
              )}

              {aiChoice === "offline" && (
                <div className="rounded-xl border border-border/80 bg-card p-4 text-[12.5px] leading-relaxed text-muted-foreground">
                  纯离线模式下，Zeta 仅使用本地 L0 代码/终端自动直通 + L1 Rime 混合拼音引擎，响应低于
                  1ms，完全不访问网络。随时可以在「AI 模型」页开启本地或云端模型。
                </div>
              )}
            </>
          )}

          {step === 3 && (
            <>
              <div className="space-y-2.5">
                <div className="text-[12.5px] font-medium text-foreground">选择悬浮胶囊主题</div>
                <div className="grid grid-cols-3 gap-2.5">
                  {Object.entries(THEME_PRESETS).map(([key, preset]) => {
                    const active = theme.preset === key;
                    return (
                      <button
                        key={key}
                        type="button"
                        onClick={() => onApplyThemePreset(key)}
                        className={`rounded-xl border p-3 text-left transition-colors ${
                          active
                            ? "border-primary bg-sidebar-row-selected"
                            : "border-border/80 bg-card hover:bg-sidebar-row-hover"
                        }`}
                      >
                        <div
                          data-capsule-stage="true"
                          className="flex items-center gap-1.5 rounded-lg border px-2 py-1 text-[11px]"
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
                        <div className="mt-2 text-[11.5px] font-medium text-foreground">
                          {THEME_LABELS[key] ?? key}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="rounded-xl border border-border/80 bg-card p-4">
                <div className="mb-2.5 flex items-center gap-1.5 text-[12.5px] font-medium text-foreground">
                  <Keyboard className="h-3.5 w-3.5 text-primary" />
                  <span>核心快捷键速览</span>
                </div>
                <div className="grid grid-cols-2 gap-2.5 text-[12px]">
                  {[
                    { key: "Space", desc: "英文字母直接上屏，空格自动转中文/中英混排" },
                    { key: "Tab", desc: "替换后展开同音候选条（支持 1-9 / 翻页）" },
                    { key: "Alt + Backspace", desc: "一键撤回为原英文并记录轻量偏好" },
                    { key: "Alt + Return", desc: "采纳悬浮语境纠错建议" },
                  ].map((item) => (
                    <div
                      key={item.key}
                      className="rounded-lg border border-border/70 bg-muted/60 p-2.5"
                    >
                      <kbd className="kbd-cap">{item.key}</kbd>
                      <p className="mt-1.5 text-[11.5px] leading-relaxed text-muted-foreground">
                        {item.desc}
                      </p>
                    </div>
                  ))}
                </div>
              </div>
            </>
          )}
        </div>

        {/* Footer Controls */}
        <div className="flex items-center justify-between border-t border-border/70 bg-sidebar px-6 py-3.5">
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
              <Button size="sm" disabled={installingDict} onClick={() => setStep((s) => (s === 1 ? 2 : 3))}>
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
                {aiChoice === "api" ? "完成并分配模型" : "完成并开始使用"}
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
