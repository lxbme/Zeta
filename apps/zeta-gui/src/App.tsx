import { useCallback, useEffect, useRef, useState } from "react";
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
  Undo2,
  X,
} from "lucide-react";
import logoUrl from "./assets/logo.png";
import { api, THEME_PRESETS } from "./api";
import {
  applyT3Palette,
  DEFAULT_PANEL_THEME,
  type PanelThemeSettings,
} from "./lib/t3Palette";
import { DiagnosticsView } from "./components/DiagnosticsView";
import { MemoryView } from "./components/MemoryView";
import { ModelsView } from "./components/ModelsView";
import { OnboardingWizard } from "./components/OnboardingWizard";
import { PanelThemeView } from "./components/PanelThemeView";
import { VoiceView } from "./components/VoiceView";
import { QuickSetupView } from "./components/QuickSetupView";
import { TelemetryDashboard } from "./components/TelemetryDashboard";
import { ThemeView } from "./components/ThemeView";
import { Button } from "./components/ui/button";
import type {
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
    subtitle: "设置录音快捷键，选择本机或云端语音识别服务",
    icon: Mic,
  },
  {
    key: "models",
    group: "settings",
    label: "AI 模型",
    title: "AI 模型与推理引擎",
    subtitle: "配置 L3 云端语境纠错、L2 本地小模型与自定义 API 节点",
    icon: Cpu,
  },
  {
    key: "theme",
    group: "settings",
    label: "胶囊外观",
    title: "悬浮胶囊外观",
    subtitle: "自定义候选条配色、字号、圆角并实时热更新",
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
    subtitle: "管理个性化纠错偏好与自定义项目热词",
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
    try {
      const raw = window.localStorage.getItem("zeta-gui-panel-theme");
      if (raw) {
        const parsed = JSON.parse(raw) as Partial<PanelThemeSettings>;
        return {
          appearance: parsed.appearance === "dark" ? "dark" : "light",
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
      const legacy = window.localStorage.getItem("zeta-gui-ui-theme");
      if (legacy === "dark" || legacy === "light") {
        return { ...DEFAULT_PANEL_THEME, appearance: legacy };
      }
    } catch {
      // Ignore storage errors
    }
    return DEFAULT_PANEL_THEME;
  });
  const [nav, setNav] = useState<NavKey>("setup");
  const [navQuery, setNavQuery] = useState("");
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [config, setConfig] = useState<ConfigSummary | null>(null);
  const [stats, setStats] = useState<StatsSnapshot | null>(null);
  const [models, setModels] = useState<ModelsOverviewDto | null>(null);
  const [theme, setTheme] = useState<ThemeConfig>(THEME_PRESETS["catppuccin-mocha"]);
  const [savedTheme, setSavedTheme] = useState<ThemeConfig>(THEME_PRESETS["catppuccin-mocha"]);
  const [memory, setMemory] = useState<MemoryEntryDto[]>([]);
  const [wordsPath, setWordsPath] = useState("");
  const [wordsContent, setWordsContent] = useState("");
  const [savedWordsContent, setSavedWordsContent] = useState("");
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [assets, setAssets] = useState<AssetStatusDto | null>(null);
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [onboardingAutoChecked, setOnboardingAutoChecked] = useState(false);
  const [mirror, setMirror] = useState<DownloadMirror>("hf_mirror");

  const [refreshing, setRefreshing] = useState(false);
  const [daemonError, setDaemonError] = useState<string | null>(null);
  const [savingTheme, setSavingTheme] = useState(false);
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
      const [st, sp, md, cfg, ast] = await Promise.all([
        api.getStatus(),
        api.getStats(),
        api.getModels(),
        api.getConfig().catch(() => null),
        api.getAssets().catch(() => null),
      ]);
      setStatus(st);
      setStats(sp);
      setModels(md);
      if (cfg) {
        setConfig(cfg);
        if (!onboardingAutoChecked) {
          setOnboardingAutoChecked(true);
          if (cfg.onboarding_completed === false) {
            setShowOnboarding(true);
          }
        }
      }
      if (ast) setAssets(ast);
      setMirror(md.mirror);
      setDaemonError(null);
    } catch (err) {
      setDaemonError(String(err));
      flash(`连接 daemon 失败: ${String(err)}`, "error");
    } finally {
      setRefreshing(false);
    }
  }, [flash]);

  const loadThemeAndLexicon = useCallback(async () => {
    try {
      const [th, mem, [wp, wc], doc] = await Promise.all([
        api.getTheme(),
        api.listMemory(80),
        api.getUserWords(),
        api.getDoctor(),
      ]);
      setTheme(th);
      setSavedTheme(th);
      setMemory(mem);
      setWordsPath(wp);
      setWordsContent(wc);
      setSavedWordsContent(wc);
      setDoctor(doc);
    } catch {
      // Non-fatal on initial load
    }
  }, []);

  useEffect(() => {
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
  }, [refreshCore, loadThemeAndLexicon]);

  useEffect(() => {
    if (models?.active_download?.status !== "downloading") return;
    const id = window.setInterval(() => {
      void api.getModels().then(setModels).catch(() => {});
    }, 900);
    return () => window.clearInterval(id);
  }, [models?.active_download?.status]);

  useEffect(() => {
    const stage = assets?.active_task?.stage;
    if (stage !== "downloading" && stage !== "extracting" && stage !== "resolving") return;
    const id = window.setInterval(() => {
      void api
        .getAssets()
        .then((next) => {
          setAssets(next);
          if (next.active_task?.stage === "completed") {
            void api.getModels().then(setModels).catch(() => {});
          }
        })
        .catch(() => {});
    }, 800);
    return () => window.clearInterval(id);
  }, [assets?.active_task?.stage]);

  const handleInstallRimeDict = async (includeWanxiang: boolean) => {
    try {
      await api.installRimeDict(includeWanxiang, mirror);
      const ast = await api.getAssets();
      setAssets(ast);
      flash("开始后台拉取雾凇拼音词库");
    } catch (e) {
      flash(`拉取词库失败: ${String(e)}`, "error");
    }
  };

  const handleInstallLlamaRuntime = async (backend: RuntimeBackend = "auto") => {
    try {
      await api.installLlamaRuntime(backend);
      const ast = await api.getAssets();
      setAssets(ast);
      flash("开始后台下载 llama-server 运行时");
    } catch (e) {
      flash(`下载运行时失败: ${String(e)}`, "error");
    }
  };

  const handleApplyThemePreset = async (presetKey: string) => {
    const preset = THEME_PRESETS[presetKey];
    if (!preset) return;
    await handleSaveTheme(preset);
  };

  const handleCompleteOnboarding = async () => {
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
      flash(`已切换引擎：${ov.active_profile}`);
    } catch (e) {
      flash(`切换失败: ${String(e)}`, "error");
    }
  };

  const handleDownloadModel = async (modelId: string) => {
    try {
      await api.downloadModel(modelId, mirror);
      const ov = await api.getModels();
      setModels(ov);
      flash(`开始下载 ${modelId}`);
    } catch (e) {
      flash(`下载失败: ${String(e)}`, "error");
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

  const handleUpsertProfile = async (
    profile: LlmProfileUpsert,
    bindTarget?: "semantic" | "fast"
  ): Promise<boolean> => {
    try {
      const ov = await api.upsertLlmProfile(profile, true);
      setModels(ov);
      if (bindTarget === "semantic") {
        await api.updateRuntimeConfig(
          { semantic_profile: profile.name, semantic_enabled: true },
          true
        );
      } else if (bindTarget === "fast") {
        await api.selectLocalBackend("external_ollama", undefined, profile.name, true);
      }
      await refreshCore();
      flash(
        bindTarget === "semantic"
          ? `节点 ${profile.name} 已保存并设为 L3 语境模型`
          : `节点 ${profile.name} 已保存并热生效`
      );
      return true;
    } catch (e) {
      flash(`保存节点失败: ${String(e)}`, "error");
      return false;
    }
  };

  const handleDeleteProfile = async (name: string) => {
    try {
      const ov = await api.deleteLlmProfile(name, true);
      setModels(ov);
      await refreshCore();
      flash(`已删除节点 ${name}`);
    } catch (e) {
      flash(`删除失败: ${String(e)}`, "error");
    }
  };

  const handleProbeProfile = async (name: string): Promise<ProfileProbeResult | null> => {
    try {
      const res = await api.probeLlmProfile(name);
      flash(
        res.ok ? `${name} 连通正常 (${res.latency_ms}ms)` : `${name} 探测失败: ${res.detail}`,
        res.ok ? "ok" : "error"
      );
      return res;
    } catch (e) {
      flash(`探测失败: ${String(e)}`, "error");
      return null;
    }
  };

  const handleSaveTheme = async (next: ThemeConfig) => {
    setSavingTheme(true);
    try {
      const saved = await api.updateTheme(next, true);
      setTheme(saved);
      setSavedTheme(saved);
      flash("主题已保存并热生效");
    } catch (e) {
      flash(`保存失败: ${String(e)}`, "error");
    } finally {
      setSavingTheme(false);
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

  const handleRunDoctor = async () => {
    setRefreshing(true);
    try {
      setDoctor(await api.getDoctor());
      flash("系统体检完成");
    } catch (e) {
      flash(`体检失败: ${String(e)}`, "error");
    } finally {
      setRefreshing(false);
    }
  };

  const themeDirty = JSON.stringify(theme) !== JSON.stringify(savedTheme);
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
        onClick={() => setNav(key)}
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
        {/* Top-Left Brand Header (Zeta bold + Type light + version badge) */}
        <div className="flex h-13 shrink-0 items-center justify-between gap-2 px-4">
          <div className="flex items-center gap-2.5 min-w-0">
            <img
              src={logoUrl}
              alt="ZetaType"
              className="size-6 shrink-0 rounded-[7px] ring-1 ring-sidebar-border/80"
            />
            <span className="flex items-baseline text-[15px] leading-none tracking-[-0.02em] text-sidebar-foreground">
              <span className="font-semibold">Zeta</span>
              <span className="font-light text-sidebar-foreground/80">Type</span>
            </span>
          </div>
          <span className="shrink-0 rounded-md border border-sidebar-border bg-sidebar-control-surface/80 px-1.5 py-0.5 font-mono text-[10.5px] font-medium leading-none text-sidebar-muted-foreground tabular-nums">
            v0.1.1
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
                status ? "bg-emerald-500" : "bg-red-500"
              }`}
            />
            <span className="truncate font-mono text-[11.5px]">
              {status ? `${status.pinyin_engine} · ${status.active_sessions}` : "服务离线"}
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
      <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <header className="flex h-12 shrink-0 items-center gap-3 border-b border-border/60 ps-5 pe-3">
          <nav aria-label="设置面包屑" className="flex items-center gap-2 text-sm min-w-0">
            <span className="text-muted-foreground">
              {activeNav.group === "settings" ? "设置" : "监控"}
            </span>
            <span className="text-muted-foreground/50">/</span>
            <h1 className="font-medium text-foreground truncate">{activeNav.label}</h1>
          </nav>

          <div className="ms-auto flex shrink-0 items-center gap-1">
            {nav === "voice" ? (
              <Button size="xs" variant="ghost" type="reset" form="voice-settings" disabled={!config?.voice}>
                <Undo2 className="size-3.5" />
                还原
              </Button>
            ) : (
              <>
                <Button size="xs" variant="ghost" onClick={handleReload}>
                  <RefreshCw className="size-3.5" />
                  热重载配置
                </Button>
                <Button size="xs" variant="ghost" onClick={refreshCore} disabled={refreshing}>
                  <RotateCcw className={`size-3.5 ${refreshing ? "animate-spin" : ""}`} />
                  刷新
                </Button>
              </>
            )}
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

        <div className="flex-1 overflow-y-auto">
          {nav === "setup" && (
            <QuickSetupView
              status={status}
              config={config}
              models={models}
              doctor={doctor}
              onModeChange={handleModeChange}
              onSemanticChange={handleSemanticChange}
              onSemanticProfileChange={handleSemanticProfileChange}
              onApplyPresetBundle={handleApplyPresetBundle}
              onNavigate={setNav}
            />
          )}
          {nav === "voice" && config?.voice && (
            <VoiceView key={JSON.stringify(config.voice)} config={config.voice} onSave={handleUpdateRuntime} />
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
            <ThemeView
              theme={theme}
              dirty={themeDirty}
              saving={savingTheme}
              onChange={setTheme}
              onSave={handleSaveTheme}
              onRevert={() => setTheme(savedTheme)}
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
              loading={refreshing}
              onRunDoctor={handleRunDoctor}
            />
          )}
        </div>
      </main>

      {showOnboarding && (
        <OnboardingWizard
          status={status}
          assets={assets}
          models={models}
          theme={theme}
          mirror={mirror}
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
