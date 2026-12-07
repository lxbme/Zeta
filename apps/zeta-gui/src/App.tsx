import React, { useCallback, useEffect, useState } from "react";
import {
  Activity,
  BookOpen,
  CheckCircle2,
  Cpu,
  Download,
  HeartPulse,
  Palette,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
  Zap,
} from "lucide-react";
import { api, isTauriRuntime, THEME_PRESETS } from "./api";
import { CapsulePreview } from "./components/CapsulePreview";
import type {
  DaemonStatus,
  DoctorReport,
  DownloadMirror,
  LocalBackendMode,
  MemoryEntryDto,
  ModelsOverviewDto,
  StatsSnapshot,
  ThemeConfig,
} from "./types";

type TabId = "dashboard" | "models" | "theme" | "memory" | "doctor";

export function App() {
  const [tab, setTab] = useState<TabId>("dashboard");
  const [toast, setToast] = useState<string | null>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [stats, setStats] = useState<StatsSnapshot | null>(null);
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [models, setModels] = useState<ModelsOverviewDto | null>(null);
  const [mirror, setMirror] = useState<DownloadMirror>("hf_mirror");
  const [theme, setTheme] = useState<ThemeConfig>(THEME_PRESETS["catppuccin-mocha"]);
  const [memory, setMemory] = useState<MemoryEntryDto[]>([]);
  const [memQuery, setMemQuery] = useState("");
  const [userWordsPath, setUserWordsPath] = useState("~/.config/zeta/user_words.txt");
  const [userWords, setUserWords] = useState("");
  const [busy, setBusy] = useState(false);

  const notify = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3200);
  }, []);

  const refreshCore = useCallback(async () => {
    try {
      const [st, sp] = await Promise.all([api.getStatus(), api.getStats()]);
      setStatus(st);
      setStats(sp);
    } catch (e) {
      notify(`连接守护进程失败: ${e}`);
    }
  }, [notify]);

  const refreshTab = useCallback(
    async (target: TabId) => {
      try {
        if (target === "dashboard") {
          await refreshCore();
        } else if (target === "models") {
          const m = await api.getModels();
          setModels(m);
          setMirror(m.mirror);
        } else if (target === "theme") {
          setTheme(await api.getTheme());
        } else if (target === "memory") {
          const [mem, [p, words]] = await Promise.all([
            api.listMemory(100),
            api.getUserWords(),
          ]);
          setMemory(mem);
          setUserWordsPath(p);
          setUserWords(words);
        } else if (target === "doctor") {
          setDoctor(await api.getDoctor());
        }
      } catch (e) {
        notify(`加载失败: ${e}`);
      }
    },
    [notify, refreshCore]
  );

  useEffect(() => {
    void refreshCore();
    void refreshTab(tab);
  }, [tab, refreshCore, refreshTab]);

  // Poll download progress while a GGUF download is running
  useEffect(() => {
    if (tab !== "models" || models?.active_download?.status !== "downloading") return;
    const id = setInterval(() => {
      void api.getModels().then(setModels);
    }, 1000);
    return () => clearInterval(id);
  }, [tab, models?.active_download?.status]);

  const navItems: { id: TabId; label: string; icon: React.ReactNode }[] = [
    { id: "dashboard", label: "概览与遥测", icon: <Activity className="w-4 h-4" /> },
    { id: "models", label: "模型与引擎", icon: <Cpu className="w-4 h-4" /> },
    { id: "theme", label: "悬浮胶囊主题", icon: <Palette className="w-4 h-4" /> },
    { id: "memory", label: "记忆与词库", icon: <BookOpen className="w-4 h-4" /> },
    { id: "doctor", label: "健康体检", icon: <HeartPulse className="w-4 h-4" /> },
  ];

  const acceptDenom = (stats?.semantic_accepts ?? 0) + (stats?.semantic_ignores ?? 0);
  const acceptRate =
    acceptDenom > 0 ? (((stats?.semantic_accepts ?? 0) / acceptDenom) * 100).toFixed(1) : "0.0";
  const privacyTotal =
    (stats?.privacy_password_blocks ?? 0) +
    (stats?.privacy_app_blocks ?? 0) +
    (stats?.privacy_secret_blocks ?? 0);

  const activeLocalMode: LocalBackendMode =
    models?.active_profile === "managed_local"
      ? "managed_local"
      : models?.active_profile === "disabled"
        ? "disabled"
        : "external_ollama";

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[#11111b] text-[#cdd6f4]">
      {/* Left Sidebar */}
      <aside className="w-56 shrink-0 border-r border-[#1e1e2e] bg-[#181825] flex flex-col">
        <div className="px-5 py-5 border-b border-[#1e1e2e]">
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-lg bg-[#89b4fa]/20 border border-[#89b4fa]/40 flex items-center justify-center text-[#89b4fa]">
              <Zap className="w-4 h-4 fill-current" />
            </div>
            <div>
              <div className="font-semibold text-sm tracking-tight">Zeta IME</div>
              <div className="text-[11px] text-[#7f849c]">
                {isTauriRuntime() ? "Desktop Control" : "Preview Mode"}
              </div>
            </div>
          </div>
        </div>

        <nav className="flex-1 p-3 space-y-1">
          {navItems.map((item) => {
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                onClick={() => setTab(item.id)}
                className={`w-full flex items-center gap-2.5 px-3 py-2 rounded-lg text-sm transition cursor-pointer ${
                  active
                    ? "bg-[#89b4fa]/15 text-[#89b4fa] font-medium"
                    : "text-[#a6adc8] hover:bg-[#313244]/50 hover:text-[#cdd6f4]"
                }`}
              >
                {item.icon}
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>

        <div className="p-3 border-t border-[#1e1e2e] space-y-2">
          <div className="px-2.5 py-2 rounded-lg bg-[#11111b] border border-[#313244] text-xs space-y-1">
            <div className="flex items-center justify-between">
              <span className="text-[#7f849c]">Daemon</span>
              <span className="inline-flex items-center gap-1 text-[#a6e3a1] font-medium">
                <span className="w-1.5 h-1.5 rounded-full bg-[#a6e3a1]" />
                v{status?.protocol_version ?? 1}
              </span>
            </div>
            <div className="flex items-center justify-between text-[#a6adc8]">
              <span>词库</span>
              <span className="font-mono text-[11px]">{status?.pinyin_engine ?? "librime"}</span>
            </div>
          </div>

          <button
            onClick={async () => {
              setBusy(true);
              try {
                await api.reloadConfig();
                await refreshCore();
                notify("已原子热重载配置与词库");
              } finally {
                setBusy(false);
              }
            }}
            disabled={busy}
            className="w-full flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-[#313244] hover:bg-[#45475a] text-xs font-medium text-[#cdd6f4] transition cursor-pointer"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${busy ? "animate-spin" : ""}`} />
            热重载配置
          </button>
        </div>
      </aside>

      {/* Main Content */}
      <main className="flex-1 overflow-y-auto p-7 relative">
        {toast && (
          <div className="fixed top-4 right-5 z-50 px-3.5 py-2 rounded-lg bg-[#1e1e2e] border border-[#89b4fa]/50 text-xs text-[#cdd6f4] shadow-xl">
            {toast}
          </div>
        )}

        {/* 1. DASHBOARD */}
        {tab === "dashboard" && (
          <div className="max-w-4xl space-y-6">
            <div className="flex items-center justify-between">
              <div>
                <h1 className="text-xl font-semibold">概览与实时遥测</h1>
                <p className="text-xs text-[#7f849c] mt-0.5">
                  纯本地零明文统计 · 与 CLI 共享 `zeta-protocol` 统一控制面
                </p>
              </div>
              <div className="flex items-center gap-2">
                <button
                  onClick={() => void refreshCore()}
                  className="px-3 py-1.5 rounded-lg bg-[#1e1e2e] border border-[#313244] hover:border-[#45475a] text-xs flex items-center gap-1.5 cursor-pointer"
                >
                  <RefreshCw className="w-3.5 h-3.5" /> 刷新
                </button>
                <button
                  onClick={async () => {
                    await api.resetStats();
                    await refreshCore();
                    notify("统计计数已重置");
                  }}
                  className="px-3 py-1.5 rounded-lg bg-[#1e1e2e] border border-[#313244] hover:border-[#f38ba8]/50 text-xs text-[#a6adc8] hover:text-[#f38ba8] flex items-center gap-1.5 cursor-pointer"
                >
                  <RotateCcw className="w-3.5 h-3.5" /> 重置计数
                </button>
              </div>
            </div>

            {/* Quick Runtime Toggles */}
            <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-3">
                <div className="text-xs font-medium text-[#a6adc8]">输入交互模式（热切换）</div>
                <div className="grid grid-cols-2 gap-2">
                  {(
                    [
                      ["stream_replace", "流式原地替换", "英文默认 · 零打断"],
                      ["preedit_popup", "传统候选弹窗", "经典拼音选词"],
                    ] as const
                  ).map(([val, title, sub]) => {
                    const active = status?.input_mode === val;
                    return (
                      <button
                        key={val}
                        onClick={async () => {
                          await api.updateRuntimeConfig({ input_mode: val }, true);
                          await refreshCore();
                          notify(`已切换为 ${title}`);
                        }}
                        className={`p-3 rounded-lg border text-left transition cursor-pointer ${
                          active
                            ? "bg-[#89b4fa]/15 border-[#89b4fa] text-[#cdd6f4]"
                            : "bg-[#11111b] border-[#313244] text-[#a6adc8] hover:border-[#45475a]"
                        }`}
                      >
                        <div className="text-sm font-medium">{title}</div>
                        <div className="text-[11px] opacity-70 mt-0.5">{sub}</div>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-3">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-[#a6adc8]">异步语义校验大脑</span>
                  <Sparkles className="w-3.5 h-3.5 text-[#a6e3a1]" />
                </div>
                <div className="grid grid-cols-3 gap-2">
                  {(
                    [
                      ["suggest", "轻提示采纳", true, "suggest"],
                      ["auto", "无感回改", true, "auto_apply"],
                      ["off", "关闭", false, undefined],
                    ] as const
                  ).map(([key, label, enabled, mode]) => {
                    const active = enabled
                      ? Boolean(status?.semantic_enabled && status?.semantic_apply_mode === mode)
                      : !status?.semantic_enabled;
                    return (
                      <button
                        key={key}
                        onClick={async () => {
                          await api.updateRuntimeConfig(
                            { semantic_enabled: enabled, semantic_apply_mode: mode },
                            true
                          );
                          await refreshCore();
                          notify(`语义校验已设为：${label}`);
                        }}
                        className={`py-2.5 px-2 rounded-lg border text-xs font-medium transition cursor-pointer ${
                          active
                            ? "bg-[#a6e3a1]/15 border-[#a6e3a1] text-[#a6e3a1]"
                            : "bg-[#11111b] border-[#313244] text-[#a6adc8] hover:border-[#45475a]"
                        }`}
                      >
                        {label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            {/* Metric Cards */}
            <div className="grid grid-cols-2 md:grid-cols-4 gap-4">
              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244]">
                <div className="text-xs text-[#7f849c]">L1 本地同步延迟</div>
                <div className="text-2xl font-semibold mt-1 font-mono text-[#89b4fa]">
                  {stats?.l1_latency_p50_us ?? 0}µs
                </div>
                <div className="text-[11px] text-[#6c7086] mt-1">
                  P99 {stats?.l1_latency_p99_us ?? 0}µs · 替换 {stats?.stream_replaces ?? 0} 次
                </div>
              </div>

              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244]">
                <div className="text-xs text-[#7f849c]">语义建议采纳率</div>
                <div className="text-2xl font-semibold mt-1 font-mono text-[#a6e3a1]">
                  {acceptRate}%
                </div>
                <div className="text-[11px] text-[#6c7086] mt-1">
                  采纳 {stats?.semantic_accepts ?? 0} / 建议 {stats?.semantic_suggestions ?? 0} · 撤回 {stats?.semantic_undos ?? 0}
                </div>
              </div>

              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244]">
                <div className="text-xs text-[#7f849c] flex items-center gap-1">
                  <ShieldCheck className="w-3.5 h-3.5 text-[#f38ba8]" /> 隐私拦截保护
                </div>
                <div className="text-2xl font-semibold mt-1 font-mono text-[#f38ba8]">
                  {privacyTotal}
                </div>
                <div className="text-[11px] text-[#6c7086] mt-1">
                  密码框 {stats?.privacy_password_blocks ?? 0} · 黑名单 {stats?.privacy_app_blocks ?? 0} · 密钥 {stats?.privacy_secret_blocks ?? 0}
                </div>
              </div>

              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244]">
                <div className="text-xs text-[#7f849c]">今日云端估算花费</div>
                <div className="text-2xl font-semibold mt-1 font-mono text-[#fab387]">
                  ${(stats?.cloud_daily_estimated_cost_usd ?? 0).toFixed(4)}
                </div>
                <div className="text-[11px] text-[#6c7086] mt-1">
                  请求 {stats?.cloud_daily_requests ?? 0}/{stats?.daily_max_requests ?? 1500} · 上限 ${(stats?.daily_max_cost_usd ?? 0.5).toFixed(2)}
                </div>
              </div>
            </div>
          </div>
        )}

        {/* 2. MODELS & ENGINES */}
        {tab === "models" && (
          <div className="max-w-4xl space-y-6">
            <div>
              <h1 className="text-xl font-semibold">模型与推理引擎</h1>
              <p className="text-xs text-[#7f849c] mt-0.5">
                支持非技术用户开箱即用的自托管 `llama-server` 侧车（支持国内镜像一键下载与空闲休眠），并完整保留外部 Ollama 方案
              </p>
            </div>

            {/* 3-Way Local Backend Selector */}
            <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
              {(
                [
                  [
                    "managed_local",
                    "内置自托管 (llama-server)",
                    "零命令行 · 崩溃隔离 · 笔记本空闲自动休眠",
                  ],
                  [
                    "external_ollama",
                    "外部 Ollama（保留方案）",
                    "复用本机 / 局域网已有 Ollama 服务",
                  ],
                  [
                    "disabled",
                    "纯离线极速模式",
                    "仅 rime-ice + 规则 L1（<1ms，零额外内存）",
                  ],
                ] as const
              ).map(([mode, title, desc]) => {
                const active = activeLocalMode === mode;
                return (
                  <button
                    key={mode}
                    onClick={async () => {
                      const updated = await api.selectLocalBackend(mode, undefined, undefined, true);
                      setModels(updated);
                      await refreshCore();
                      notify(`本地快速引擎已切换为：${title}`);
                    }}
                    className={`p-4 rounded-xl border text-left transition cursor-pointer ${
                      active
                        ? "bg-[#89b4fa]/15 border-[#89b4fa]"
                        : "bg-[#181825] border-[#313244] hover:border-[#45475a]"
                    }`}
                  >
                    <div className="text-sm font-semibold">{title}</div>
                    <div className="text-xs text-[#a6adc8] mt-1">{desc}</div>
                  </button>
                );
              })}
            </div>

            {/* Sidecar Status & Mirror Selector */}
            <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] flex flex-wrap items-center justify-between gap-4">
              <div className="text-xs space-y-1">
                <div>
                  <span className="text-[#7f849c]">侧车状态：</span>
                  <span className="font-mono text-[#89b4fa]">{models?.sidecar_state ?? "stopped"}</span>
                  {models?.sidecar_port && <span className="text-[#a6e3a1]"> (127.0.0.1:{models.sidecar_port})</span>}
                  <span className="text-[#6c7086]"> · 本机内存 {models?.system_ram_gb ?? 16} GB · 空闲休眠 {models?.idle_sleep_secs ?? 900}s</span>
                </div>
                <div className="text-[#a6adc8]">
                  llama-server：{models?.server_bin_found ? models.server_bin_path : "未检测到（将二进制放入 ~/.local/share/zeta/bin/ 即可启用自托管）"}
                </div>
              </div>
              <div className="flex items-center gap-2 text-xs">
                <span className="text-[#7f849c]">下载镜像：</span>
                {(
                  [
                    ["hf_mirror", "HF-Mirror (国内推荐)"],
                    ["hugging_face", "HuggingFace 官方"],
                  ] as const
                ).map(([m, label]) => (
                  <button
                    key={m}
                    onClick={() => setMirror(m)}
                    className={`px-2.5 py-1 rounded-md border cursor-pointer ${
                      mirror === m
                        ? "bg-[#89b4fa]/20 border-[#89b4fa] text-[#89b4fa]"
                        : "bg-[#11111b] border-[#313244] text-[#a6adc8]"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            {/* Active Download Bar */}
            {models?.active_download && (
              <div className="p-4 rounded-xl bg-[#181825] border border-[#89b4fa]/40 space-y-2">
                <div className="flex items-center justify-between text-xs">
                  <span className="font-medium">
                    正在下载 {models.active_download.model_id}（{models.active_download.status}）
                  </span>
                  <span className="font-mono text-[#89b4fa]">
                    {(models.active_download.downloaded_bytes / 1048576).toFixed(1)} MB /{" "}
                    {(models.active_download.total_bytes / 1048576).toFixed(1)} MB
                  </span>
                </div>
                <div className="h-2 rounded-full bg-[#11111b] overflow-hidden">
                  <div
                    className="h-full bg-[#89b4fa] transition-all"
                    style={{
                      width: `${
                        models.active_download.total_bytes > 0
                          ? Math.min(
                              100,
                              (models.active_download.downloaded_bytes /
                                models.active_download.total_bytes) *
                                100
                            )
                          : 0
                      }%`,
                    }}
                  />
                </div>
                {models.active_download.error && (
                  <div className="text-xs text-[#f38ba8]">{models.active_download.error}</div>
                )}
              </div>
            )}

            {/* Curated GGUF Catalog */}
            <div className="space-y-3">
              {models?.models.map((m) => (
                <div
                  key={m.entry.id}
                  className={`p-4 rounded-xl border flex items-center justify-between gap-4 ${
                    m.active
                      ? "bg-[#89b4fa]/10 border-[#89b4fa]"
                      : "bg-[#181825] border-[#313244]"
                  }`}
                >
                  <div>
                    <div className="flex items-center gap-2">
                      <span className="font-semibold text-sm">{m.entry.display_name}</span>
                      {m.entry.recommended && (
                        <span className="px-1.5 py-0.5 rounded text-[10px] bg-[#a6e3a1]/20 text-[#a6e3a1] font-medium">
                          推荐
                        </span>
                      )}
                      <span className="text-xs font-mono text-[#7f849c]">
                        {m.entry.size_mb} MB · ≥{m.entry.min_ram_gb}GB RAM
                      </span>
                    </div>
                    <div className="text-xs text-[#a6adc8] mt-1">{m.entry.description}</div>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    {m.installed ? (
                      <button
                        onClick={async () => {
                          const updated = await api.selectLocalBackend(
                            "managed_local",
                            m.entry.id,
                            undefined,
                            true
                          );
                          setModels(updated);
                          notify(`已启用自托管模型 ${m.entry.display_name}`);
                        }}
                        className="px-3 py-1.5 rounded-lg bg-[#89b4fa] text-[#11111b] text-xs font-semibold cursor-pointer"
                      >
                        {m.active ? "当前使用中" : "启用此模型"}
                      </button>
                    ) : (
                      <button
                        onClick={async () => {
                          await api.downloadModel(m.entry.id, mirror);
                          setModels(await api.getModels());
                          notify(`已开始后台下载 ${m.entry.display_name}`);
                        }}
                        className="px-3 py-1.5 rounded-lg bg-[#313244] hover:bg-[#45475a] text-xs font-medium flex items-center gap-1.5 cursor-pointer"
                      >
                        <Download className="w-3.5 h-3.5" /> 一键下载
                      </button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* 3. CAPSULE THEME STUDIO */}
        {tab === "theme" && (
          <div className="max-w-4xl space-y-6">
            <div className="flex items-center justify-between">
              <div>
                <h1 className="text-xl font-semibold">悬浮胶囊主题工作室</h1>
                <p className="text-xs text-[#7f849c] mt-0.5">
                  编辑 `~/.config/zeta/theme.toml`，`zeta-wayland` 约 2 秒自动热重载
                </p>
              </div>
              <button
                onClick={async () => {
                  const saved = await api.updateTheme(theme, true);
                  setTheme(saved);
                  notify("主题已保存至 ~/.config/zeta/theme.toml");
                }}
                className="px-3.5 py-1.5 rounded-lg bg-[#89b4fa] hover:bg-[#b4befe] text-[#11111b] text-xs font-semibold flex items-center gap-1.5 cursor-pointer"
              >
                <Save className="w-3.5 h-3.5" /> 保存并应用
              </button>
            </div>

            <CapsulePreview theme={theme} />

            {/* Built-in Presets */}
            <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
              {Object.entries(THEME_PRESETS).map(([name, preset]) => {
                const active = theme.preset === name;
                return (
                  <button
                    key={name}
                    onClick={() => setTheme({ ...preset })}
                    className={`p-3 rounded-xl border text-left transition cursor-pointer ${
                      active
                        ? "border-[#89b4fa] bg-[#89b4fa]/10"
                        : "border-[#313244] bg-[#181825] hover:border-[#45475a]"
                    }`}
                  >
                    <div className="flex items-center gap-1.5 mb-2">
                      {[preset.background, preset.accent_color, preset.semantic_accent_color, preset.keycap_bg].map(
                        (col, idx) => (
                          <span
                            key={idx}
                            className="w-3.5 h-3.5 rounded-full border border-white/20"
                            style={{ backgroundColor: col }}
                          />
                        )
                      )}
                    </div>
                    <div className="text-xs font-medium">{name}</div>
                  </button>
                );
              })}
            </div>

            {/* Sliders & Color Pickers */}
            <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-4">
                <div className="text-xs font-medium text-[#a6adc8]">排版与几何尺寸</div>
                <label className="block text-xs space-y-1">
                  <span className="text-[#7f849c]">字体族 (Font Family)</span>
                  <input
                    value={theme.font_family}
                    onChange={(e) => setTheme({ ...theme, font_family: e.target.value })}
                    className="w-full px-2.5 py-1.5 rounded-lg bg-[#11111b] border border-[#313244] text-xs font-mono"
                  />
                </label>
                <label className="block text-xs space-y-1">
                  <div className="flex justify-between">
                    <span className="text-[#7f849c]">字号</span>
                    <span className="font-mono">{theme.font_size} pt</span>
                  </div>
                  <input
                    type="range"
                    min={10}
                    max={18}
                    step={0.5}
                    value={theme.font_size}
                    onChange={(e) => setTheme({ ...theme, font_size: Number(e.target.value) })}
                    className="w-full accent-[#89b4fa]"
                  />
                </label>
                <label className="block text-xs space-y-1">
                  <div className="flex justify-between">
                    <span className="text-[#7f849c]">胶囊圆角</span>
                    <span className="font-mono">{theme.border_radius} px</span>
                  </div>
                  <input
                    type="range"
                    min={4}
                    max={18}
                    step={1}
                    value={theme.border_radius}
                    onChange={(e) => setTheme({ ...theme, border_radius: Number(e.target.value) })}
                    className="w-full accent-[#89b4fa]"
                  />
                </label>
                <label className="block text-xs space-y-1">
                  <div className="flex justify-between">
                    <span className="text-[#7f849c]">语义建议停留时长</span>
                    <span className="font-mono">{theme.semantic_hint_timeout_ms} ms</span>
                  </div>
                  <input
                    type="range"
                    min={2000}
                    max={12000}
                    step={500}
                    value={theme.semantic_hint_timeout_ms}
                    onChange={(e) =>
                      setTheme({ ...theme, semantic_hint_timeout_ms: Number(e.target.value) })
                    }
                    className="w-full accent-[#89b4fa]"
                  />
                </label>
              </div>

              <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-3">
                <div className="text-xs font-medium text-[#a6adc8]">配色方案（支持 #RRGGBBAA）</div>
                {(
                  [
                    ["background", "胶囊背景"],
                    ["text_color", "正文颜色"],
                    ["accent_color", "高亮与选中色"],
                    ["semantic_accent_color", "语义建议色"],
                    ["keycap_bg", "键帽底色"],
                    ["keycap_border", "键帽边框色"],
                  ] as const
                ).map(([field, label]) => (
                  <div key={field} className="flex items-center justify-between gap-2 text-xs">
                    <span className="text-[#7f849c]">{label}</span>
                    <div className="flex items-center gap-2">
                      <input
                        type="color"
                        value={theme[field].slice(0, 7)}
                        onChange={(e) => {
                          const alpha = theme[field].length === 9 ? theme[field].slice(7) : "";
                          setTheme({ ...theme, [field]: e.target.value + alpha });
                        }}
                        className="w-6 h-6 rounded border-0 bg-transparent cursor-pointer"
                      />
                      <input
                        value={theme[field]}
                        onChange={(e) => setTheme({ ...theme, [field]: e.target.value })}
                        className="w-24 px-2 py-1 rounded bg-[#11111b] border border-[#313244] font-mono text-[11px]"
                      />
                    </div>
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}

        {/* 4. MEMORY & LEXICON */}
        {tab === "memory" && (
          <div className="max-w-4xl space-y-6">
            <div>
              <h1 className="text-xl font-semibold">纠错记忆与自定义词库</h1>
              <p className="text-xs text-[#7f849c] mt-0.5">
                管理 SQLite 温和偏置记忆，或编辑自定义英文/技术热词（保存自动热重载）
              </p>
            </div>

            {/* Memory Table */}
            <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-3">
              <div className="flex items-center justify-between gap-3">
                <div className="relative flex-1 max-w-xs">
                  <Search className="w-3.5 h-3.5 text-[#7f849c] absolute left-2.5 top-2.5" />
                  <input
                    placeholder="搜索拼音或词条..."
                    value={memQuery}
                    onChange={(e) => setMemQuery(e.target.value)}
                    className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-[#11111b] border border-[#313244] text-xs"
                  />
                </div>
                <button
                  onClick={async () => {
                    await api.clearMemory();
                    setMemory([]);
                    notify("已清空全部 SQLite 纠错记忆");
                  }}
                  className="px-3 py-1.5 rounded-lg bg-[#f38ba8]/15 border border-[#f38ba8]/40 text-xs text-[#f38ba8] flex items-center gap-1.5 cursor-pointer"
                >
                  <Trash2 className="w-3.5 h-3.5" /> 清空全部
                </button>
              </div>

              <div className="divide-y divide-[#313244]/70 max-h-56 overflow-y-auto">
                {memory
                  .filter(
                    (m) =>
                      !memQuery ||
                      m.raw_input.includes(memQuery.toLowerCase()) ||
                      m.preferred_text.includes(memQuery)
                  )
                  .map((m) => (
                    <div
                      key={`${m.app_category}-${m.sub_mode}-${m.raw_input}`}
                      className="py-2 flex items-center justify-between text-xs"
                    >
                      <div className="flex items-center gap-3">
                        <span className="font-mono text-[#89b4fa]">{m.raw_input}</span>
                        <span className="text-[#cdd6f4] font-medium">{m.preferred_text}</span>
                        <span className="text-[11px] text-[#6c7086]">
                          {m.app_category} · count={m.count}
                        </span>
                      </div>
                      <button
                        onClick={async () => {
                          await api.forgetMemory(m.raw_input);
                          setMemory((prev) => prev.filter((x) => x.raw_input !== m.raw_input));
                          notify(`已遗忘 "${m.raw_input}"`);
                        }}
                        className="text-[#7f849c] hover:text-[#f38ba8] cursor-pointer"
                      >
                        遗忘
                      </button>
                    </div>
                  ))}
                {memory.length === 0 && (
                  <div className="py-6 text-center text-xs text-[#6c7086]">暂无记忆词条</div>
                )}
              </div>
            </div>

            {/* User Words Editor */}
            <div className="p-4 rounded-xl bg-[#181825] border border-[#313244] space-y-3">
              <div className="flex items-center justify-between">
                <div>
                  <div className="text-sm font-medium">自定义热词表 (user_words.txt)</div>
                  <div className="text-[11px] font-mono text-[#7f849c]">{userWordsPath}</div>
                </div>
                <button
                  onClick={async () => {
                    await api.saveUserWords(userWords);
                    notify("user_words.txt 已保存并热重载");
                  }}
                  className="px-3 py-1.5 rounded-lg bg-[#89b4fa] text-[#11111b] text-xs font-semibold flex items-center gap-1.5 cursor-pointer"
                >
                  <Save className="w-3.5 h-3.5" /> 保存并热重载
                </button>
              </div>
              <textarea
                rows={7}
                value={userWords}
                onChange={(e) => setUserWords(e.target.value)}
                className="w-full p-3 rounded-lg bg-[#11111b] border border-[#313244] font-mono text-xs leading-relaxed"
              />
            </div>
          </div>
        )}

        {/* 5. DOCTOR */}
        {tab === "doctor" && (
          <div className="max-w-4xl space-y-5">
            <div className="flex items-center justify-between">
              <div>
                <h1 className="text-xl font-semibold">系统健康体检</h1>
                <p className="text-xs text-[#7f849c] mt-0.5">
                  Daemon v{doctor?.daemon_version ?? "0.1.0"} · Protocol v{doctor?.protocol_version ?? 1}
                </p>
              </div>
              <button
                onClick={async () => {
                  setDoctor(await api.getDoctor());
                  notify("体检已完成");
                }}
                className="px-3 py-1.5 rounded-lg bg-[#313244] hover:bg-[#45475a] text-xs font-medium flex items-center gap-1.5 cursor-pointer"
              >
                <RefreshCw className="w-3.5 h-3.5" /> 重新体检
              </button>
            </div>

            <div className="space-y-2.5">
              {doctor?.checks.map((c) => (
                <div
                  key={c.id}
                  className="p-4 rounded-xl bg-[#181825] border border-[#313244] flex items-start justify-between gap-4"
                >
                  <div className="space-y-1">
                    <div className="flex items-center gap-2">
                      <CheckCircle2
                        className={`w-4 h-4 ${
                          c.status === "ok"
                            ? "text-[#a6e3a1]"
                            : c.status === "warn"
                              ? "text-[#f9e2af]"
                              : "text-[#f38ba8]"
                        }`}
                      />
                      <span className="font-medium text-sm">{c.title}</span>
                    </div>
                    <div className="text-xs text-[#a6adc8] pl-6">{c.detail}</div>
                    {c.hint && <div className="text-xs text-[#89b4fa] pl-6">→ {c.hint}</div>}
                  </div>
                  <span
                    className={`px-2 py-0.5 rounded text-[10px] font-semibold uppercase ${
                      c.status === "ok"
                        ? "bg-[#a6e3a1]/15 text-[#a6e3a1]"
                        : c.status === "warn"
                          ? "bg-[#f9e2af]/15 text-[#f9e2af]"
                          : "bg-[#f38ba8]/15 text-[#f38ba8]"
                    }`}
                  >
                    {c.status}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
export default App;
