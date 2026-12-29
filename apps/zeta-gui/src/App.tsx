import { assetTaskRunning } from "./assetTask";
import { lazy, Suspense, useCallback, useDeferredValue, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AlertCircle, CheckCircle2, FileCog, RefreshCw, RotateCcw } from "lucide-react";
import { PanelSidebar, pageTitle, type NavKey } from "./components/PanelSidebar";
import "./control-center.css";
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
import { PanelSurface } from "./components/ui/PanelSurface";
import { Button } from "./components/ui/button";
import type {
  AssetInstallKind,
  AssetStatusDto,
  ConfigSummary,
  DaemonStatus,
  DoctorReport,
  DownloadMirror,
  LlmProfileUpsert,
  LocalBackendMode,
  MemoryEntryDto,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  RuntimeConfigPatch,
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
    try {
      window.localStorage.setItem("zeta-gui-panel-theme", JSON.stringify(panelTheme));
    } catch {
      // Ignore storage errors in restricted contexts
    }
    return applyT3Palette(tintSource, panelTheme.appearance, panelTheme.tintMode);
  }, [panelTheme, theme.accent_color]);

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
  const toggleAppearance = () => setPanelTheme(prev => ({
    ...prev, appearance: prev.appearance === "dark" ? "light" : "dark",
  }));

  return (
    <div className="control-center relative flex h-screen w-screen overflow-hidden bg-background text-foreground select-none"
      data-tint={panelTheme.tintMode}>
      <PanelSidebar
        current={nav}
        dark={panelTheme.appearance === "dark"}
        themeDirty={themeDirty}
        wordsDirty={wordsDirty}
        status={status}
        connecting={connecting}
        checking={checking}
        doctor={doctor}
        onNavigate={key => {
          if (key === targetNav) return;
          if (themeNavigation.current) themeNavigation.current.leave(() => setNav(key));
          else setNav(key);
        }}
        onWelcome={() => setShowOnboarding(true)}
        onAppearance={toggleAppearance}
      />
      <main aria-busy={targetNav !== nav} className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <header className="panel-toolbar">
          <h1>{pageTitle(nav)}</h1>
          <button type="button" className="panel-control" title={config?.config_path} onClick={handleReload}>
            <PanelSurface outlined /><FileCog size={16} />重新加载配置
          </button>
          <button type="button" className="panel-icon" title="刷新" disabled={refreshing} onClick={refreshCore}>
            <PanelSurface /><RefreshCw className={refreshing ? "animate-spin" : undefined} />
          </button>
          {nav === "telemetry" && (
            <Button size="xs" variant="outline" onClick={handleResetStats}>
              <RotateCcw className="size-3" />重置计数
            </Button>
          )}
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
          <div key={nav} className="flex-1 overflow-y-auto">
            {nav === "setup" && (
              <QuickSetupView
                dark={panelTheme.appearance === "dark"}
                status={status}
                config={config}
                models={models}
                onUpdate={handleUpdateRuntime}
                onManageModels={() => setNav("models")}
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
          onToggleAppearance={toggleAppearance}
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
        <div role={toast.tone === "error" ? "alert" : "status"}
          className={`pointer-events-none fixed bottom-4 right-5 z-50 flex items-center gap-2 rounded-[8px] border px-3 py-2 text-[12px] shadow-xl ${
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
