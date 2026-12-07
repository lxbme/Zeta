import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  BookOpen,
  Cpu,
  HeartPulse,
  Palette,
  RefreshCw,
  RotateCcw,
} from "lucide-react";
import { api, THEME_PRESETS } from "./api";
import { DiagnosticsView } from "./components/DiagnosticsView";
import { MemoryView } from "./components/MemoryView";
import { ModelsView } from "./components/ModelsView";
import { TelemetryDashboard } from "./components/TelemetryDashboard";
import { ThemeView } from "./components/ThemeView";
import { Button } from "./components/ui/button";
import type {
  DaemonStatus,
  DoctorReport,
  DownloadMirror,
  InputMode,
  LocalBackendMode,
  MemoryEntryDto,
  ModelsOverviewDto,
  SemanticApplyMode,
  StatsSnapshot,
  ThemeConfig,
} from "./types";

type NavKey = "overview" | "models" | "theme" | "memory" | "diagnostics";

const NAV_ITEMS: Array<{ key: NavKey; label: string; title: string; subtitle: string; icon: typeof Activity }> = [
  {
    key: "overview",
    label: "概览与遥测",
    title: "概览与实时遥测",
    subtitle: "零明文统计 · 与 CLI 共享 zeta-protocol 统一控制面",
    icon: Activity,
  },
  {
    key: "models",
    label: "模型与引擎",
    title: "模型与推理引擎",
    subtitle: "自托管 llama-server Sidecar、外部 Ollama 与离线引擎管理",
    icon: Cpu,
  },
  {
    key: "theme",
    label: "悬浮胶囊主题",
    title: "悬浮胶囊外观工坊",
    subtitle: "实时调整 Wayland 悬浮胶囊配色、圆角、字体并热更新至 theme.toml",
    icon: Palette,
  },
  {
    key: "memory",
    label: "记忆与词库",
    title: "纠错记忆与自定义词库",
    subtitle: "管理 SQLite 个性化纠错偏好与 user_words.txt 项目热词",
    icon: BookOpen,
  },
  {
    key: "diagnostics",
    label: "健康体检",
    title: "系统健康诊断",
    subtitle: "校验 Rime 引擎、语言模型、窗口感知与本地/云端推理连通性",
    icon: HeartPulse,
  },
];

export function App() {
  const [nav, setNav] = useState<NavKey>("overview");
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [stats, setStats] = useState<StatsSnapshot | null>(null);
  const [models, setModels] = useState<ModelsOverviewDto | null>(null);
  const [theme, setTheme] = useState<ThemeConfig>(THEME_PRESETS["catppuccin-mocha"]);
  const [memory, setMemory] = useState<MemoryEntryDto[]>([]);
  const [wordsPath, setWordsPath] = useState("");
  const [wordsContent, setWordsContent] = useState("");
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [mirror, setMirror] = useState<DownloadMirror>("hf_mirror");

  const [refreshing, setRefreshing] = useState(false);
  const [savingTheme, setSavingTheme] = useState(false);
  const [savingWords, setSavingWords] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const flash = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((curr) => (curr === msg ? null : curr));
    }, 2800);
  }, []);

  const refreshCore = useCallback(async () => {
    setRefreshing(true);
    try {
      const [st, sp, md] = await Promise.all([api.getStatus(), api.getStats(), api.getModels()]);
      setStatus(st);
      setStats(sp);
      setModels(md);
      setMirror(md.mirror);
    } catch (err) {
      flash(`连接 daemon 失败: ${String(err)}`);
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
      setMemory(mem);
      setWordsPath(wp);
      setWordsContent(wc);
      setDoctor(doc);
    } catch {
      // Non-fatal on initial load
    }
  }, []);

  useEffect(() => {
    void refreshCore();
    void loadThemeAndLexicon();
  }, [refreshCore, loadThemeAndLexicon]);

  // Poll faster while a GGUF download is active
  useEffect(() => {
    if (models?.active_download?.status !== "downloading") return;
    const id = window.setInterval(() => {
      void api.getModels().then(setModels).catch(() => {});
    }, 900);
    return () => window.clearInterval(id);
  }, [models?.active_download?.status]);

  const handleModeChange = async (mode: InputMode) => {
    try {
      await api.updateRuntimeConfig({ input_mode: mode }, true);
      await refreshCore();
      flash(mode === "stream_replace" ? "已切换为流式原地替换" : "已切换为传统候选弹窗");
    } catch (e) {
      flash(`切换失败: ${String(e)}`);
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
      flash("语义校验策略已更新并持久化");
    } catch (e) {
      flash(`更新失败: ${String(e)}`);
    }
  };

  const handleResetStats = async () => {
    try {
      await api.resetStats();
      await refreshCore();
      flash("遥测统计计数已重置");
    } catch (e) {
      flash(`重置失败: ${String(e)}`);
    }
  };

  const handleReload = async () => {
    try {
      await api.reloadConfig();
      await refreshCore();
      flash("配置与词库已热重载");
    } catch (e) {
      flash(`重载失败: ${String(e)}`);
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
      flash(`已切换本地推理后端：${ov.active_profile}`);
    } catch (e) {
      flash(`切换后端失败: ${String(e)}`);
    }
  };

  const handleDownloadModel = async (modelId: string) => {
    try {
      await api.downloadModel(modelId, mirror);
      const ov = await api.getModels();
      setModels(ov);
      flash(`开始下载 ${modelId}`);
    } catch (e) {
      flash(`启动下载失败: ${String(e)}`);
    }
  };

  const handleSaveTheme = async (next: ThemeConfig) => {
    setSavingTheme(true);
    try {
      const saved = await api.updateTheme(next, true);
      setTheme(saved);
      flash("主题已写入 ~/.config/zeta/theme.toml 并热生效");
    } catch (e) {
      flash(`保存主题失败: ${String(e)}`);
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
      flash(`操作失败: ${String(e)}`);
    }
  };

  const handleClearMemory = async () => {
    try {
      await api.clearMemory();
      setMemory([]);
      flash("已清空全部纠错记忆");
    } catch (e) {
      flash(`清空失败: ${String(e)}`);
    }
  };

  const handleSaveWords = async () => {
    setSavingWords(true);
    try {
      const [p, c] = await api.saveUserWords(wordsContent);
      setWordsPath(p);
      setWordsContent(c);
      flash("自定义词库已保存并热重载");
    } catch (e) {
      flash(`保存词库失败: ${String(e)}`);
    } finally {
      setSavingWords(false);
    }
  };

  const handleRunDoctor = async () => {
    setRefreshing(true);
    try {
      setDoctor(await api.getDoctor());
      flash("系统自检完成");
    } catch (e) {
      flash(`自检失败: ${String(e)}`);
    } finally {
      setRefreshing(false);
    }
  };

  const activeNav = NAV_ITEMS.find((n) => n.key === nav)!;

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[#09090b] text-zinc-100 select-none">
      {/* Slim Linear/Vercel-style Navigation Sidebar */}
      <aside className="flex w-52 shrink-0 flex-col border-r border-zinc-800/80 bg-[#09090b]">
        {/* Brand */}
        <div className="flex h-12 items-center gap-2.5 border-b border-zinc-800/80 px-4">
          <div className="flex h-6 w-6 items-center justify-center rounded-md border border-zinc-700 bg-zinc-900 font-mono text-xs font-bold text-zinc-100">
            Z
          </div>
          <div className="flex items-baseline gap-1.5">
            <span className="text-xs font-semibold tracking-tight text-zinc-100">Zeta</span>
            <span className="font-mono text-[10px] text-zinc-500">v0.1</span>
          </div>
        </div>

        {/* Navigation Links */}
        <nav className="flex-1 space-y-0.5 p-2">
          {NAV_ITEMS.map(({ key, label, icon: Icon }) => {
            const active = nav === key;
            return (
              <button
                key={key}
                type="button"
                onClick={() => setNav(key)}
                className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-xs transition-colors cursor-pointer ${
                  active
                    ? "bg-zinc-900 text-zinc-50 font-medium"
                    : "text-zinc-400 hover:bg-zinc-900/50 hover:text-zinc-200"
                }`}
              >
                <Icon className={`h-3.5 w-3.5 ${active ? "text-zinc-100" : "text-zinc-500"}`} />
                <span>{label}</span>
              </button>
            );
          })}
        </nav>

        {/* Compact Daemon Footer (No heavy card) */}
        <div className="border-t border-zinc-800/80 px-3.5 py-3 space-y-2.5">
          <div className="space-y-1 text-[11px]">
            <div className="flex items-center justify-between">
              <span className="text-zinc-500">Daemon</span>
              <span className="flex items-center gap-1.5 font-mono text-zinc-300">
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    status ? "bg-emerald-400" : "bg-zinc-600"
                  }`}
                />
                {status ? `v${status.protocol_version}` : "离线"}
              </span>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-zinc-500">引擎</span>
              <span className="font-mono text-zinc-300">{status?.pinyin_engine ?? "—"}</span>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-zinc-500">活跃会话</span>
              <span className="font-mono text-zinc-300 tabular-nums">
                {status?.active_sessions ?? 0}
              </span>
            </div>
          </div>

          <Button size="sm" variant="outline" className="w-full" onClick={handleReload}>
            <RefreshCw className="h-3 w-3" />
            热重载配置
          </Button>
        </div>
      </aside>

      {/* Main Content Area */}
      <main className="flex flex-1 flex-col min-w-0 overflow-hidden">
        {/* Compact Sticky Top Header */}
        <header className="flex h-12 shrink-0 items-center justify-between border-b border-zinc-800/80 px-5">
          <div className="flex items-baseline gap-3 min-w-0">
            <h1 className="text-sm font-semibold tracking-tight text-zinc-50 truncate">
              {activeNav.title}
            </h1>
            <span className="hidden md:inline text-[11px] text-zinc-500 truncate">
              {activeNav.subtitle}
            </span>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {toast && (
              <span className="mr-2 rounded border border-zinc-800 bg-zinc-900 px-2 py-0.5 text-[11px] text-zinc-300">
                {toast}
              </span>
            )}
            <Button size="sm" variant="ghost" onClick={refreshCore} disabled={refreshing}>
              <RefreshCw className={`h-3 w-3 ${refreshing ? "animate-spin" : ""}`} />
              刷新
            </Button>
            {nav === "overview" && (
              <Button size="sm" variant="outline" onClick={handleResetStats}>
                <RotateCcw className="h-3 w-3" />
                重置计数
              </Button>
            )}
          </div>
        </header>

        {/* Scrollable Flush Body */}
        <div className="flex-1 overflow-y-auto">
          {nav === "overview" && (
            <TelemetryDashboard
              status={status}
              stats={stats}
              onModeChange={handleModeChange}
              onSemanticChange={handleSemanticChange}
            />
          )}
          {nav === "models" && (
            <ModelsView
              models={models}
              mirror={mirror}
              onMirrorChange={setMirror}
              onSelectBackend={handleSelectBackend}
              onDownload={handleDownloadModel}
            />
          )}
          {nav === "theme" && (
            <ThemeView
              theme={theme}
              saving={savingTheme}
              onChange={setTheme}
              onSave={handleSaveTheme}
            />
          )}
          {nav === "memory" && (
            <MemoryView
              entries={memory}
              wordsPath={wordsPath}
              wordsContent={wordsContent}
              savingWords={savingWords}
              onWordsChange={setWordsContent}
              onSaveWords={handleSaveWords}
              onForget={handleForgetMemory}
              onClearAll={handleClearMemory}
            />
          )}
          {nav === "diagnostics" && (
            <DiagnosticsView
              report={doctor}
              loading={refreshing}
              onRunDoctor={handleRunDoctor}
            />
          )}
        </div>
      </main>
    </div>
  );
}

export default App;
