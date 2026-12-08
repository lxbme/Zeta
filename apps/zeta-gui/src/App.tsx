import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  AlertCircle,
  BookOpen,
  CheckCircle2,
  Cpu,
  HeartPulse,
  Palette,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Sparkles,
} from "lucide-react";
import logoUrl from "./assets/logo.png";
import { api, THEME_PRESETS } from "./api";
import { DiagnosticsView } from "./components/DiagnosticsView";
import { MemoryView } from "./components/MemoryView";
import { ModelsView } from "./components/ModelsView";
import { OnboardingWizard } from "./components/OnboardingWizard";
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

type NavKey = "setup" | "models" | "theme" | "memory" | "telemetry" | "diagnostics";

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
    label: "外观主题",
    title: "悬浮胶囊外观",
    subtitle: "自定义候选条配色、字号、圆角并实时热更新",
    icon: Palette,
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
  const [nav, setNav] = useState<NavKey>("setup");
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
  const settingsItems = NAV_ITEMS.filter((n) => n.group === "settings");
  const monitorItems = NAV_ITEMS.filter((n) => n.group === "monitor");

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
        onClick={() => setNav(key)}
        className={`flex w-full items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[13px] transition-colors cursor-pointer ${
          active
            ? "bg-white/[0.09] text-white font-medium"
            : "text-[#9a9aa4] hover:bg-white/[0.045] hover:text-[#e4e4e7]"
        }`}
      >
        <span className="flex items-center gap-2.5 min-w-0">
          <Icon className={`h-4 w-4 shrink-0 ${active ? "text-[#ececee]" : "text-[#757580]"}`} />
          <span className="truncate">{label}</span>
        </span>
        {showDot && (
          <span
            className={`h-1.5 w-1.5 rounded-full ${
              key === "diagnostics" ? "bg-amber-400" : "bg-[#3b82f6]"
            }`}
          />
        )}
      </button>
    );
  };

  return (
    <div className="relative flex h-screen w-screen overflow-hidden bg-[#111113] text-[#ececee] select-none">
      {/* Clean macOS / Linear-style Sidebar */}
      <aside className="flex w-[216px] shrink-0 flex-col border-r border-white/[0.07] bg-[#151517]">
        {/* Brand with Actual Project Logo */}
        <div className="flex h-13 items-center gap-2.5 px-4">
          <img
            src={logoUrl}
            alt="Zeta"
            className="h-6 w-6 shrink-0 rounded-[6px]"
          />
          <span className="text-[13.5px] font-semibold tracking-tight text-white">Zeta</span>
          <span className="font-mono text-[11px] text-[#6d6d78]">v0.1</span>
        </div>

        {/* Navigation Groups */}
        <nav className="flex-1 overflow-y-auto px-2.5 py-2 space-y-5">
          <div className="space-y-0.5">
            <div className="px-2.5 pb-1 text-[11px] font-medium text-[#6d6d78]">设置</div>
            {settingsItems.map(renderNavItem)}
          </div>

          <div className="space-y-0.5">
            <div className="px-2.5 pb-1 text-[11px] font-medium text-[#6d6d78]">监控</div>
            {monitorItems.map(renderNavItem)}
          </div>
        </nav>

        {/* Quiet Minimal Daemon Footer (No heavy card) */}
        <div className="border-t border-white/[0.07] px-3.5 py-3 space-y-2">
          <div className="flex items-center justify-between text-[11.5px]">
            <span className="flex items-center gap-1.5 text-[#a1a1aa]">
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  status ? "bg-emerald-400" : "bg-red-400"
                }`}
              />
              {status ? "服务在线" : "服务离线"}
            </span>
            <span className="font-mono text-[11px] text-[#757580]">
              {status ? `${status.pinyin_engine} · ${status.active_sessions}` : "—"}
            </span>
          </div>
          <Button size="xs" variant="outline" className="w-full" onClick={handleReload}>
            <RefreshCw className="h-3 w-3" />
            热重载配置
          </Button>
          <Button
            size="xs"
            variant="ghost"
            className="w-full text-[#8e8e98] hover:text-white"
            onClick={() => setShowOnboarding(true)}
          >
            <Sparkles className="h-3 w-3" />
            首次引导向导
          </Button>
        </div>
      </aside>

      {/* Main Content */}
      <main className="flex flex-1 flex-col min-w-0 overflow-hidden bg-[#111113]">
        <header className="flex h-13 shrink-0 items-center justify-between border-b border-white/[0.07] px-7">
          <div className="flex items-baseline gap-2.5 min-w-0">
            <h1 className="text-[14px] font-semibold tracking-tight text-white truncate">
              {activeNav.title}
            </h1>
            <span className="hidden md:inline text-[12px] text-[#757580] truncate">
              {activeNav.subtitle}
            </span>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            <Button size="xs" variant="ghost" onClick={refreshCore} disabled={refreshing}>
              <RefreshCw className={`h-3 w-3 ${refreshing ? "animate-spin" : ""}`} />
              刷新
            </Button>
            {nav === "telemetry" && (
              <Button size="xs" variant="outline" onClick={handleResetStats}>
                <RotateCcw className="h-3 w-3" />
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
