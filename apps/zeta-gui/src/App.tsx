import { assetTaskRunning } from "./assetTask";
import { lazy, Suspense, useCallback, useDeferredValue, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  Activity,
  AlertCircle,
  BookOpen,
  CheckCircle2,
  Cpu,
  HeartPulse,
  Mic,
  Monitor,
  Moon,
  Palette,
  RefreshCw,
  RotateCcw,
  Search,
  SlidersHorizontal,
  Sparkles,
  Sun,
  X,
} from "lucide-react";
import lockupInk from "../../../brand/logos/lockup-ink.svg";
import lockupWhite from "../../../brand/logos/lockup-white.svg";
import { api, THEME_PRESETS } from "./api";
import {
  applyT3Palette,
  DEFAULT_PANEL_THEME,
  type PanelThemeSettings,
} from "./lib/t3Palette";
import { DiagnosticsView } from "./components/DiagnosticsView";
import { OnboardingWizard } from "./components/OnboardingWizard";
import { PanelThemeView } from "./components/PanelThemeView";
import { QuickSetupView } from "./components/QuickSetupView";
import type { ThemeNavigation } from "./theme/ThemeLibrary";
import { Button } from "./components/ui/button";
import type {
  AssetInstallKind,
  AssetStatusDto,
  ConfigSummary,
  DaemonStatus,
  DoctorReport,
  DownloadMirror,
  InputMode,
  LlmProfileUpsert,
  LocalBackendMode,
  MemoryEntryDto,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  RuntimeConfigPatch,
  SemanticApplyMode,
  StatsSnapshot,
  ThemeConfig,
} from "./types";

const MemoryView = lazy(() => import("./components/MemoryView").then(m => ({ default: m.MemoryView })));
const ModelsView = lazy(() => import("./components/ModelsView").then(m => ({ default: m.ModelsView })));
const VoiceView = lazy(() => import("./components/VoiceView").then(m => ({ default: m.VoiceView })));
const TelemetryDashboard = lazy(() =>
  import("./components/TelemetryDashboard").then(m => ({ default: m.TelemetryDashboard }))
);
const ThemeLibrary = lazy(() => import("./theme/ThemeLibrary").then(m => ({ default: m.ThemeLibrary })));

type NavKey =
  | "setup"
  | "voice"
  | "models"
  | "theme"
  | "panel-theme"
  | "memory"
  | "telemetry"
  | "diagnostics";

interface NavItem {
  key: NavKey;
  group: "settings" | "monitor";
  label: string;
  title: string;
  subtitle: string;
  icon: typeof Activity;
}

const NAV_ITEMS: NavItem[] = [
  {
    key: "setup",
    group: "settings",
    label: "常规与输入",
    title: "常规与输入",
    subtitle: "输入方式、语境纠错与常用快捷键",
    icon: SlidersHorizontal,
  },
  {
    key: "voice",
    group: "settings",
    label: "语音输入",
    title: "语音输入",
    subtitle: "录音快捷键 阿里云百炼 Qwen 豆包语音 OpenRouter 本地识别",
    icon: Mic,
  },
  {
    key: "models",
    group: "settings",
    label: "AI 模型",
    title: "AI 模型与推理引擎",
    subtitle: "模型节点 Endpoint API Key L2 实时选词 L3 语境纠错",
    icon: Cpu,
  },
  {
    key: "theme",
    group: "settings",
    label: "胶囊外观",
    title: "悬浮胶囊外观",
    subtitle: "主题库 立绘 候选条 场景 配色 字号 圆角 导入 导出",
    icon: Palette,
  },
  {
    key: "panel-theme",
    group: "settings",
    label: "面板主题",
    title: "控制面板主题",
    subtitle: "设置控制中心明暗模式与表面着色风格",
    icon: Monitor,
  },
  {
    key: "memory",
    group: "settings",
    label: "词库与记忆",
    title: "词库与纠错记忆",
    subtitle: "分别管理个人词库、纠错偏好与自定义热词",
    icon: BookOpen,
  },
  {
    key: "telemetry",
    group: "monitor",
    label: "使用统计",
    title: "使用统计与性能",
    subtitle: "本地零明文统计 · 按键路由、响应延迟、语义采纳率与配额",
    icon: Activity,
  },
  {
    key: "diagnostics",
    group: "monitor",
    label: "系统体检",
    title: "系统体检",
    subtitle: "检查拼音引擎、语言模型与窗口感知状态",
    icon: HeartPulse,
  },
];

export function App() {
  const [panelTheme, setPanelTheme] = useState<PanelThemeSettings>(() => {
    // The document already resolved the saved or legacy appearance before first paint.
    const appearance = document.documentElement.dataset.theme === "dark" ? "dark" : "light";
    try {
      const raw = window.localStorage.getItem("zeta-gui-panel-theme");
      if (raw) {
        const parsed = JSON.parse(raw) as Partial<PanelThemeSettings>;
        return {
          appearance,
          tintMode:
            parsed.tintMode === "accent" || parsed.tintMode === "custom"
              ? parsed.tintMode
              : "neutral",
          customTintColor:
            typeof parsed.customTintColor === "string" && /^#[0-9a-fA-F]{6}$/.test(parsed.customTintColor)
              ? parsed.customTintColor
              : DEFAULT_PANEL_THEME.customTintColor,
        };
      }
    } catch {
      // Ignore storage errors
    }
    return { ...DEFAULT_PANEL_THEME, appearance };
  });
  const [targetNav, setNav] = useState<NavKey>("setup");
  // Keep the current page painted until the requested module is ready.
  const nav = useDeferredValue(targetNav);
  const [navQuery, setNavQuery] = useState("");
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [config, setConfig] = useState<ConfigSummary | null>(null);
  const [stats, setStats] = useState<StatsSnapshot | null>(null);
  const [models, setModels] = useState<ModelsOverviewDto | null>(null);
  const [theme, setTheme] = useState<ThemeConfig>(THEME_PRESETS["catppuccin-mocha"]);
  const [themeDirty, setThemeDirty] = useState(false);
  const themeNavigation = useRef<ThemeNavigation>(null);
  const [memory, setMemory] = useState<MemoryEntryDto[]>([]);
  const [legacyUnavailable, setLegacyUnavailable] = useState(false);
  const [wordsPath, setWordsPath] = useState("");
  const [wordsContent, setWordsContent] = useState("");
  const [savedWordsContent, setSavedWordsContent] = useState("");
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [checking, setChecking] = useState(true);
  const doctorRequest = useRef(0);
  const [assets, setAssets] = useState<AssetStatusDto | null>(null);
  const [showOnboarding, setShowOnboarding] = useState("__ZETA_ONBOARDING__" in window);
  const onboardingAutoChecked = useRef(showOnboarding);
  const [mirror, setMirror] = useState<DownloadMirror>("hf_mirror");

  const [refreshing, setRefreshing] = useState(false);
  const [daemonError, setDaemonError] = useState<string | null>(null);
  const [savingWords, setSavingWords] = useState(false);
  const [toast, setToast] = useState<{ msg: string; tone: "ok" | "error" } | null>(null);

  const flash = useCallback((msg: string, tone: "ok" | "error" = "ok") => {
    setToast({ msg, tone });
    window.setTimeout(() => {
      setToast((curr) => (curr?.msg === msg ? null : curr));
    }, 2800);
  }, []);

  const refreshCore = useCallback(async () => {
    setRefreshing(true);
    try {
      const [st, md, cfg] = await Promise.all([
        api.getStatus(),
        api.getModels(),
        api.getConfig().catch(() => null),
      ]);
      setStatus(st);
      setModels(md);
      if (cfg) {
        setConfig(cfg);
        if (!onboardingAutoChecked.current) {
          onboardingAutoChecked.current = true;
          if (cfg.onboarding_completed === false) {
            setShowOnboarding(true);
          }
        }
      }
      setMirror(md.mirror);
      setDaemonError(null);
      await Promise.all([
        api.getStats().then(setStats).catch(() => setStats(null)),
        api.getAssets().then(setAssets).catch(() => {}),
      ]);
    } catch (err) {
      setStatus(null);
      setDaemonError(String(err));
      flash(`连接 daemon 失败: ${String(err)}`, "error");
    } finally {
      setRefreshing(false);
    }
  }, [flash]);

  const loadThemeAndLexicon = useCallback(async () => {
    try {
      const [th, mem, [wp, wc]] = await Promise.all([
        api.getTheme(),
        api.listMemory(80).catch(() => null),
        api.getUserWords(),
      ]);
      setTheme(th);
      setLegacyUnavailable(mem === null);
      setMemory(mem ?? []);
      setWordsPath(wp);
      setWordsContent(wc);
      setSavedWordsContent(wc);
    } catch {
      // Non-fatal on initial load
    }
  }, []);

  const runDoctor = useCallback(async (manual = false) => {
    // A hot reload may start a newer check while an earlier network probe is pending.
    const request = ++doctorRequest.current;
    setChecking(true);
    try {
      const report = await api.getDoctor();
      if (request !== doctorRequest.current) return;
      setDoctor(report);
      if (manual) flash("系统体检完成");
    } catch (e) {
      if (request !== doctorRequest.current) return;
      setDoctor(null);
      if (manual) flash(`体检失败: ${String(e)}`, "error");
    } finally {
      if (request === doctorRequest.current) setChecking(false);
    }
  }, [flash]);

  useLayoutEffect(() => {
    document.documentElement.dataset.theme = panelTheme.appearance;
    const tintSource =
      panelTheme.tintMode === "custom"
        ? panelTheme.customTintColor
        : theme.accent_color || "#5085fb";
    applyT3Palette(tintSource, panelTheme.appearance, panelTheme.tintMode);
    try {
      window.localStorage.setItem("zeta-gui-panel-theme", JSON.stringify(panelTheme));
    } catch {
      // Ignore storage errors in restricted contexts
    }
  }, [panelTheme, theme.accent_color]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)
      ) {
        return;
      }
      event.preventDefault();
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    void refreshCore();
    void loadThemeAndLexicon();
    void runDoctor();
  }, [refreshCore, loadThemeAndLexicon, runDoctor]);

  const downloadingModel = models?.active_download?.status === "downloading"
    ? models.active_download.model_id : undefined;
  useEffect(() => {
    if (!downloadingModel && models?.sidecar_state !== "starting") return;
    let cancelled = false;
    let timer: number;
    let failures = 0;
    const interrupted = (error: string) => {
      setModels(current => current?.active_download?.status === "downloading"
        ? { ...current, active_download: { ...current.active_download, status: "failed", error } }
        : current);
    };
    const poll = async () => {
      try {
        const next = await api.getModels();
        if (cancelled) return;
        failures = 0;
        if (downloadingModel && !next.active_download) {
          interrupted("下载任务已中断，请重试。");
          return;
        }
        setModels(next);
        if (next.active_download?.status !== "downloading" && next.sidecar_state !== "starting") return;
      } catch {
        if (!cancelled && downloadingModel && ++failures >= 5) {
          interrupted("无法获取下载进度，请检查输入服务连接。");
          return;
        }
      }
      if (!cancelled) timer = window.setTimeout(poll, 900);
    };
    timer = window.setTimeout(poll, 900);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [downloadingModel, models?.sidecar_state]);

  useEffect(() => {
    const task = assets?.active_task;
    if (!task || !assetTaskRunning(task)) return;
    let cancelled = false;
    let timer: number;
    let failures = 0;
    const interrupted = (status: AssetStatusDto, error: string) => {
      setAssets({
        ...status,
        active_task: { ...task, stage: "failed", message: "无法确认安装结果", error },
      });
    };
    const poll = async () => {
      try {
        const next = await api.getAssets();
        if (cancelled) return;
        failures = 0;
        if (!next.active_task) {
          interrupted(next, "安装任务已中断，请检查当前启用的资源或重试。");
          return;
        }
        setAssets(next);
        if (!assetTaskRunning(next.active_task)) {
          if (next.active_task?.stage === "completed") {
            void api.getModels().then(setModels).catch(() => {});
            void api.getStatus().then(setStatus).catch(() => {});
          }
          return;
        }
      } catch {
        // Retry transient IPC failures without overlapping polls.
        if (!cancelled && ++failures >= 5) {
          setStatus(null);
          setDaemonError("安装进度查询中断");
          interrupted(assets, "输入服务已断开。恢复连接后，请先刷新查看安装结果。");
          return;
        }
      }
      if (!cancelled) timer = window.setTimeout(poll, 800);
    };
    timer = window.setTimeout(poll, 800);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [assets?.active_task?.stage, assets?.active_task?.kind]);

  const startAssetTask = async (kind: AssetInstallKind, start: () => Promise<string>, message: string) => {
    const previous = assets ?? await api.getAssets();
    await start();
    setDaemonError(null);
    if (!status) void api.getStatus().then(setStatus).catch(() => {});
    // Start observing immediately after acceptance, even if the first poll fails.
    setAssets({
      ...previous,
      active_task: { kind, stage: "resolving", message, downloaded_bytes: 0, total_bytes: 0 },
    });
    flash(message);
  };

  const handleInstallRimeDict = async (includeWanxiang: boolean) => {
    try {
      await startAssetTask("rime_dict", () => api.installRimeDict(includeWanxiang, mirror), "正在安装雾凇拼音");
    } catch (e) {
      flash(`安装词库失败: ${String(e)}`, "error");
    }
  };

  const handleInstallLlamaRuntime = async (backend: RuntimeBackend = "auto") => {
    try {
      await startAssetTask("llama_runtime", () => api.installLlamaRuntime(backend), "开始后台下载 llama-server 运行时");
    } catch (e) {
      flash(`下载运行时失败: ${String(e)}`, "error");
    }
  };

  const handleApplyThemePreset = async (presetKey: string) => {
    const preset = THEME_PRESETS[presetKey];
    if (!preset) return;
    await handleSaveTheme(preset);
  };

  const handleCompleteOnboarding = async (assignModels = false) => {
    if (assignModels) setNav("models");
    setShowOnboarding(false);
    try {
      await api.updateRuntimeConfig({ onboarding_completed: true }, true);
      await refreshCore();
    } catch {
      // Non-fatal if daemon offline
    }
  };

  const handleModeChange = async (mode: InputMode) => {
    try {
      await api.updateRuntimeConfig({ input_mode: mode }, true);
      await refreshCore();
      flash(mode === "stream_replace" ? "已切换为流式替换" : "已切换为传统弹窗");
    } catch (e) {
      flash(`切换失败: ${String(e)}`, "error");
    }
  };

  const handleSemanticChange = async (mode: "off" | SemanticApplyMode) => {
    try {
      if (mode === "off") {
        await api.updateRuntimeConfig({ semantic_enabled: false }, true);
      } else {
        await api.updateRuntimeConfig(
          { semantic_enabled: true, semantic_apply_mode: mode },
          true
        );
      }
      await refreshCore();
      flash("语境纠错策略已更新");
    } catch (e) {
      flash(`更新失败: ${String(e)}`, "error");
    }
  };

  const handleSemanticProfileChange = async (profile: string) => {
    try {
      await api.updateRuntimeConfig({ semantic_profile: profile }, true);
      await refreshCore();
      flash(`已切换语境模型：${profile}`);
    } catch (e) {
      flash(`切换失败: ${String(e)}`, "error");
    }
  };

  const handleApplyPresetBundle = async (
    inputMode: InputMode,
    semanticMode: "off" | SemanticApplyMode,
    label: string
  ) => {
    try {
      await api.updateRuntimeConfig(
        semanticMode === "off"
          ? { input_mode: inputMode, semantic_enabled: false }
          : {
              input_mode: inputMode,
              semantic_enabled: true,
              semantic_apply_mode: semanticMode,
            },
        true
      );
      await refreshCore();
      flash(`已应用「${label}」预设`);
    } catch (e) {
      flash(`应用失败: ${String(e)}`, "error");
    }
  };

  const handleResetStats = async () => {
    try {
      await api.resetStats();
      await refreshCore();
      flash("统计计数已重置");
    } catch (e) {
      flash(`重置失败: ${String(e)}`, "error");
    }
  };

  const handleReload = async () => {
    try {
      await api.reloadConfig();
      void runDoctor();
      await Promise.all([refreshCore(), loadThemeAndLexicon()]);
      flash("配置与词库已热重载");
    } catch (e) {
      flash(`重载失败: ${String(e)}`, "error");
    }
  };

  const handleSelectBackend = async (
    mode: LocalBackendMode,
    modelId?: string,
    ollamaProfile?: string
  ) => {
    try {
      const ov = await api.selectLocalBackend(mode, modelId, ollamaProfile, true);
      setModels(ov);
      await refreshCore();
      flash("L2 已更新");
    } catch (e) {
      flash(`切换失败: ${String(e)}`, "error");
    }
  };

  const handleDownloadModel = async (modelId: string) => {
    const task = { model_id: modelId, status: "downloading", downloaded_bytes: 0, total_bytes: 0 };
    try {
      await api.downloadModel(modelId, mirror);
      // A transient failure on the first getModels must not prevent polling.
      setModels(current => current && { ...current, active_download: task });
    } catch (e) {
      setModels(current => current && {
        ...current, active_download: { ...task, status: "failed", error: String(e) },
      });
    }
  };

  const handleUpdateRuntime = async (patch: RuntimeConfigPatch, message?: string) => {
    try {
      await api.updateRuntimeConfig(patch, true);
      await refreshCore();
      flash(message ?? "配置已保存并热生效");
    } catch (e) {
      flash(`保存失败: ${String(e)}`, "error");
    }
  };

  const handleUpsertProfile = async (profile: LlmProfileUpsert) => {
    setModels(await api.upsertLlmProfile(profile, true));
    await refreshCore();
    flash("节点已保存");
  };

  const handleDeleteProfile = async (name: string) => {
    setModels(await api.deleteLlmProfile(name, true));
    await refreshCore();
    flash("节点已删除");
  };

  const handleProbeProfile = async (name: string): Promise<ProfileProbeResult | null> => {
    try {
      return await api.probeLlmProfile(name);
    } catch (e) {
      flash(`探测失败: ${String(e)}`, "error");
      return null;
    }
  };

  const handleSaveTheme = async (next: ThemeConfig) => {
    try {
      const saved = await api.updateTheme(next, true);
      setTheme(saved);
      flash("主题已保存并热生效");
    } catch (e) {
      flash(`保存失败: ${String(e)}`, "error");
    }
  };

  const handleForgetMemory = async (raw: string) => {
    try {
      await api.forgetMemory(raw);
      setMemory(await api.listMemory(80));
      flash(`已忘记 ${raw}`);
    } catch (e) {
      flash(`操作失败: ${String(e)}`, "error");
    }
  };

  const handleClearMemory = async () => {
    try {
      await api.clearMemory();
      setMemory([]);
      flash("已清空纠错记忆");
    } catch (e) {
      flash(`清空失败: ${String(e)}`, "error");
    }
  };

  const handleSaveWords = async () => {
    setSavingWords(true);
    try {
      const [p, c] = await api.saveUserWords(wordsContent);
      setWordsPath(p);
      setWordsContent(c);
      setSavedWordsContent(c);
      flash("自定义热词已保存并热重载");
    } catch (e) {
      flash(`保存失败: ${String(e)}`, "error");
    } finally {
      setSavingWords(false);
    }
  };

  const connecting = !status && !daemonError;
  const wordsDirty = wordsContent !== savedWordsContent;
  const activeNav = NAV_ITEMS.find((n) => n.key === nav)!;
  const q = navQuery.trim().toLowerCase();
  const matchesNav = (item: NavItem) =>
    !q ||
    item.label.toLowerCase().includes(q) ||
    item.title.toLowerCase().includes(q) ||
    item.subtitle.toLowerCase().includes(q);
  const settingsItems = NAV_ITEMS.filter((n) => n.group === "settings" && matchesNav(n));
  const monitorItems = NAV_ITEMS.filter((n) => n.group === "monitor" && matchesNav(n));

  const renderNavItem = ({ key, label, icon: Icon }: NavItem) => {
    const active = nav === key;
    const showDot =
      (key === "theme" && themeDirty) ||
      (key === "memory" && wordsDirty) ||
      (key === "diagnostics" && doctor && !doctor.ok);

    return (
      <button
        key={key}
        type="button"
        data-active={active}
        onClick={() => {
          if (key === targetNav) return;
          if (themeNavigation.current) themeNavigation.current.leave(() => setNav(key));
          else setNav(key);
        }}
        className={`flex h-9 w-full items-center justify-between gap-2.5 rounded-lg px-3 py-2 text-left text-[13.5px] font-medium transition-colors cursor-pointer ${
          active
            ? "bg-sidebar-row-selected text-sidebar-foreground"
            : "text-sidebar-muted-foreground/90 hover:bg-sidebar-row-hover hover:text-sidebar-foreground active:bg-sidebar-row-active"
        }`}
      >
        <span className="flex items-center gap-2.5 min-w-0">
          <Icon
            className={`size-4 shrink-0 ${
              active ? "text-sidebar-foreground" : "text-[var(--sidebar-icon-color)]"
            }`}
          />
          <span className="truncate">{label}</span>
        </span>
        {showDot && (
          <span
            className={`size-1.5 shrink-0 rounded-full ${
              key === "diagnostics" ? "bg-amber-500" : "bg-primary"
            }`}
          />
        )}
      </button>
    );
  };

  return (
    <div className="relative flex h-screen w-screen overflow-hidden bg-background text-foreground select-none">
      {/* Spacious T3 Code Sidebar */}
      <aside className="flex w-[244px] shrink-0 flex-col border-r border-sidebar-border bg-sidebar">
        <div className="flex h-13 shrink-0 items-center justify-between gap-2 px-4">
          <img
            src={panelTheme.appearance === "dark" ? lockupWhite : lockupInk}
            width={105}
            height={28}
            alt="Zeta"
            draggable={false}
          />
          <span className="shrink-0 rounded-md border border-sidebar-border bg-sidebar-control-surface/80 px-1.5 py-0.5 font-mono text-[10.5px] font-medium leading-none text-sidebar-muted-foreground tabular-nums">
            v0.3.2
          </span>
        </div>

        {/* Sidebar Search Input with `/` Kbd */}
        <div className="px-3 pb-2">
          <div className="flex h-9 items-center gap-2.5 rounded-lg px-3 text-sidebar-muted-foreground focus-within:bg-sidebar-row-hover">
            <Search className="size-4 shrink-0 text-[var(--sidebar-icon-color)]" />
            <input
              ref={searchInputRef}
              type="text"
              value={navQuery}
              onChange={(e) => setNavQuery(e.target.value)}
              placeholder="搜索设置"
              aria-label="搜索设置"
              className="min-w-0 flex-1 bg-transparent text-[13.5px] font-medium text-sidebar-foreground placeholder:text-sidebar-muted-foreground focus:outline-none"
            />
            {navQuery ? (
              <button
                type="button"
                onClick={() => {
                  setNavQuery("");
                  searchInputRef.current?.focus();
                }}
                className="inline-flex size-5 items-center justify-center rounded text-sidebar-muted-foreground hover:text-sidebar-foreground cursor-pointer"
                aria-label="清除搜索"
              >
                <X className="size-3.5" />
              </button>
            ) : (
              <span className="kbd-cap">/</span>
            )}
          </div>
        </div>

        {/* Navigation Groups */}
        <nav className="flex-1 overflow-y-auto px-3 py-2.5 flex flex-col gap-6">
          {settingsItems.length > 0 && (
            <div className="flex flex-col gap-1">{settingsItems.map(renderNavItem)}</div>
          )}

          {monitorItems.length > 0 && (
            <div className="flex flex-col gap-1.5">
              <h3 className="px-3 text-xs font-medium text-sidebar-muted-foreground/80">
                监控与诊断
              </h3>
              <div className="flex flex-col gap-1">{monitorItems.map(renderNavItem)}</div>
            </div>
          )}

          {settingsItems.length === 0 && monitorItems.length === 0 && (
            <p className="px-3 py-8 text-center text-xs text-sidebar-muted-foreground">
              未找到匹配项
            </p>
          )}
        </nav>

        {/* Relaxed Footer with Daemon Status & Quick Actions */}
        <div className="flex items-center justify-between gap-2 border-t border-sidebar-border/60 px-4 py-3">
          <span className="flex items-center gap-2 text-xs text-sidebar-muted-foreground min-w-0">
            <span
              className={`size-1.5 shrink-0 rounded-full ${
                connecting ? "bg-muted-foreground" : status ? "bg-emerald-500" : "bg-red-500"
              }`}
            />
            <span className="truncate font-mono text-[11.5px]">
              {status ? `${status.pinyin_engine} · ${status.active_sessions}` : connecting ? "连接中…" : "服务离线"}
            </span>
          </span>

          <div className="flex items-center gap-1 shrink-0">
            <button
              type="button"
              onClick={() => setShowOnboarding(true)}
              title="首次引导向导"
              className="inline-flex size-7.5 items-center justify-center rounded-lg text-sidebar-muted-foreground hover:bg-sidebar-row-hover hover:text-sidebar-foreground transition-colors cursor-pointer"
            >
              <Sparkles className="size-3.5" />
            </button>
            <button
              type="button"
              onClick={() =>
                setPanelTheme((prev) => ({
                  ...prev,
                  appearance: prev.appearance === "dark" ? "light" : "dark",
                }))
              }
              title={panelTheme.appearance === "dark" ? "切换浅色主题" : "切换深色主题"}
              className="inline-flex size-7.5 items-center justify-center rounded-lg text-sidebar-muted-foreground hover:bg-sidebar-row-hover hover:text-sidebar-foreground transition-colors cursor-pointer"
            >
              {panelTheme.appearance === "dark" ? (
                <Sun className="size-3.5" />
              ) : (
                <Moon className="size-3.5" />
              )}
            </button>
          </div>
        </div>
      </aside>

      {/* Main Content (`_chat.settings.tsx:162-179`) */}
      <main aria-busy={targetNav !== nav} className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <header className="flex h-12 shrink-0 items-center gap-3 border-b border-border/60 ps-5 pe-3">
          <nav aria-label="设置面包屑" className="flex items-center gap-2 text-sm min-w-0">
            <span className="text-muted-foreground">
              {activeNav.group === "settings" ? "设置" : "监控"}
            </span>
            <span className="text-muted-foreground/50">/</span>
            <h1 className="font-medium text-foreground truncate">{activeNav.label}</h1>
          </nav>

          <div className="ms-auto flex shrink-0 items-center gap-1">
            <Button size="xs" variant="ghost" onClick={handleReload}>
              <RefreshCw className="size-3.5" />
              热重载配置
            </Button>
            <Button size="xs" variant="ghost" onClick={refreshCore} disabled={refreshing}>
              <RotateCcw className={`size-3.5 ${refreshing ? "animate-spin" : ""}`} />
              刷新
            </Button>
            {nav === "telemetry" && (
              <Button size="xs" variant="outline" onClick={handleResetStats}>
                <RotateCcw className="size-3" />
                重置计数
              </Button>
            )}
          </div>
        </header>

        {daemonError && (
          <div className="flex items-center justify-between gap-3 border-b border-red-500/20 bg-red-500/[0.08] px-7 py-2 text-[12px] text-red-300">
            <span className="flex items-center gap-2 truncate">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" />
              无法连接 zeta-daemon（{daemonError}）
            </span>
            <Button size="xs" variant="outline" onClick={refreshCore}>
              重试
            </Button>
          </div>
        )}

        <Suspense fallback={<p role="status" className="px-7 py-6 text-muted-foreground">加载中…</p>}>
          <div className="flex-1 overflow-y-auto">
            {nav === "setup" && (
              <QuickSetupView
                status={status}
                config={config}
                models={models}
                doctor={doctor}
                checking={checking || connecting}
                onModeChange={handleModeChange}
                onSemanticChange={handleSemanticChange}
                onSemanticProfileChange={handleSemanticProfileChange}
                onApplyPresetBundle={handleApplyPresetBundle}
                onNavigate={setNav}
              />
            )}
            {nav === "voice" && config?.voice && (
              <VoiceView config={config.voice} credentials={config.voice_credentials} onSave={async patch => {
                setConfig(await api.updateRuntimeConfig(patch, true));
              }} />
            )}
            {nav === "models" && (
              <ModelsView
                models={models}
                config={config}
                assets={assets}
                mirror={mirror}
                onMirrorChange={setMirror}
                onSelectBackend={handleSelectBackend}
                onDownload={handleDownloadModel}
                onInstallRuntime={handleInstallLlamaRuntime}
                onUpdateRuntime={handleUpdateRuntime}
                onUpsertProfile={handleUpsertProfile}
                onDeleteProfile={handleDeleteProfile}
                onProbeProfile={handleProbeProfile}
              />
            )}
            {nav === "theme" && (
              <ThemeLibrary
                navigation={themeNavigation}
                onApplied={setTheme}
                onDirty={setThemeDirty}
                notify={flash}
              />
            )}
            {nav === "panel-theme" && (
              <PanelThemeView
                panelTheme={panelTheme}
                capsuleAccentColor={theme.accent_color}
                onChange={setPanelTheme}
              />
            )}
            {nav === "memory" && (
              <MemoryView
                entries={memory}
                legacyUnavailable={legacyUnavailable}
                wordsPath={wordsPath}
                wordsContent={wordsContent}
                wordsDirty={wordsDirty}
                savingWords={savingWords}
                onWordsChange={setWordsContent}
                onSaveWords={handleSaveWords}
                onForget={handleForgetMemory}
                onClearAll={handleClearMemory}
              />
            )}
            {nav === "telemetry" && <TelemetryDashboard stats={stats} />}
            {nav === "diagnostics" && (
              <DiagnosticsView
                report={doctor}
                config={config}
                loading={checking}
                onRunDoctor={() => void runDoctor(true)}
              />
            )}
          </div>
        </Suspense>
      </main>

      {showOnboarding && (
        <OnboardingWizard
          status={status}
          assets={assets}
          models={models}
          theme={theme}
          mirror={mirror}
          onMirrorChange={setMirror}
          appearance={panelTheme.appearance}
          onToggleAppearance={() =>
            setPanelTheme((prev) => ({
              ...prev,
              appearance: prev.appearance === "dark" ? "light" : "dark",
            }))
          }
          onInstallRimeDict={handleInstallRimeDict}
          onInstallLlamaRuntime={handleInstallLlamaRuntime}
          onDownloadModel={handleDownloadModel}
          onSelectBackend={handleSelectBackend}
          onUpsertProfile={handleUpsertProfile}
          onProbeProfile={handleProbeProfile}
          onApplyThemePreset={handleApplyThemePreset}
          onComplete={handleCompleteOnboarding}
        />
      )}

      {/* Subtle Floating Toast */}
      {toast && (
        <div
          className={`fixed bottom-4 right-5 z-50 flex items-center gap-2 rounded-[8px] border px-3 py-2 text-[12px] shadow-xl ${
            toast.tone === "error"
              ? "border-red-500/30 bg-[#221416] text-red-200"
              : "border-white/[0.12] bg-[#1c1c20] text-[#ececee]"
          }`}
        >
          {toast.tone === "error" ? (
            <AlertCircle className="h-3.5 w-3.5 text-red-400 shrink-0" />
          ) : (
            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
          )}
          <span>{toast.msg}</span>
        </div>
      )}
    </div>
  );
}

export default App;
