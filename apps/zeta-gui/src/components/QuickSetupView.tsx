import { ChevronRight } from "lucide-react";
import type {
  ConfigSummary,
  DaemonStatus,
  DoctorReport,
  InputMode,
  ModelsOverviewDto,
  SemanticApplyMode,
} from "../types";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  status: DaemonStatus | null;
  config: ConfigSummary | null;
  models: ModelsOverviewDto | null;
  doctor: DoctorReport | null;
  onModeChange: (mode: InputMode) => void;
  onSemanticChange: (mode: "off" | SemanticApplyMode) => void;
  onSemanticProfileChange: (profile: string) => void;
  onApplyPresetBundle: (
    inputMode: InputMode,
    semanticMode: "off" | SemanticApplyMode,
    label: string
  ) => void;
  onNavigate: (nav: "models" | "theme" | "memory" | "telemetry" | "diagnostics") => void;
}

export function QuickSetupView({
  status,
  config,
  models,
  doctor,
  onModeChange,
  onSemanticChange,
  onSemanticProfileChange,
  onApplyPresetBundle,
  onNavigate,
}: Props) {
  const inputMode: InputMode = status?.input_mode ?? "stream_replace";
  const profiles = (models?.available_profiles ?? []).filter((p) => p !== "disabled");
  const selectedProfile = models?.semantic_profile ?? config?.semantic_profile ?? "";
  const hasProfile = profiles.includes(selectedProfile);
  const semanticMode: "off" | SemanticApplyMode = !status?.semantic_enabled || !hasProfile
    ? "off"
    : status.semantic_apply_mode === "auto_apply"
      ? "auto_apply"
      : "suggest";

  const activeBundle =
    inputMode === "stream_replace" && semanticMode === "suggest"
      ? "smart"
      : inputMode === "preedit_popup" && semanticMode === "suggest"
        ? "classic"
        : inputMode === "stream_replace" && semanticMode === "off"
          ? "offline"
          : "custom";

  const okChecks = doctor?.checks.filter((c) => c.status === "ok").length ?? 0;
  const totalChecks = doctor?.checks.length ?? 0;

  const activeLlmLabel =
    status?.llm_profile === "disabled"
      ? "已关闭（纯离线）"
      : status?.llm_profile === "managed_local"
        ? "内置托管模型"
        : status?.llm_profile || "未配置";

  return (
    <div className="mx-auto max-w-[720px] space-y-6 px-7 py-6">
      {/* Quick Preset Row */}
      <SettingsSection
        title="推荐配置"
        action={
          <span className="font-mono text-[11px] text-[#6d6d78]">
            {config?.config_path || "~/.config/zeta/config.toml"}
          </span>
        }
      >
        <SettingsGroup>
          <SettingsRow
            title="键盘输入预设"
            description="仅调整键盘输入与语境纠错，语音识别服务单独设置"
          >
            <Tabs
              value={activeBundle}
              onValueChange={(v) => {
                if (v === "smart") onApplyPresetBundle("stream_replace", "suggest", "智能无感");
                else if (v === "classic") onApplyPresetBundle("preedit_popup", "suggest", "传统习惯");
                else if (v === "offline") onApplyPresetBundle("stream_replace", "off", "纯离线");
              }}
            >
              <TabsList>
                <TabsTrigger value="smart" disabled={!hasProfile}>智能无感</TabsTrigger>
                <TabsTrigger value="classic" disabled={!hasProfile}>传统习惯</TabsTrigger>
                <TabsTrigger value="offline">纯离线</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>
        </SettingsGroup>
      </SettingsSection>

      {/* Core Input Behavior */}
      <SettingsSection title="打字与识别">
        <SettingsGroup>
          <SettingsRow
            title="输入模式"
            description={
              inputMode === "stream_replace" ? (
                <>
                  字母直接上屏，空格自动转中英（如{" "}
                  <span className="font-mono text-[11.5px] text-[#a1a1aa]">
                    tijiao github → 提交 GitHub
                  </span>
                  ）
                </>
              ) : inputMode === "stream_badge" ? (
                "按空格确认浮标中的汉字。按 Tab 展开候选，用 - 和 = 翻页，Esc 取消。"
              ) : (
                "边打字边在光标旁显示横排候选条，与系统拼音一致，按数字或空格选词。"
              )
            }
          >
            <Tabs value={inputMode} onValueChange={(v) => onModeChange(v as InputMode)}>
              <TabsList>
                <TabsTrigger value="stream_replace">流式替换</TabsTrigger>
                <TabsTrigger value="stream_badge">流式浮标</TabsTrigger>
                <TabsTrigger value="preedit_popup">传统弹窗</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>

          <SettingsRow title="停顿语境纠错">
            <Tabs
              value={semanticMode}
              onValueChange={(v) => onSemanticChange(v as "off" | SemanticApplyMode)}
            >
              <TabsList>
                <TabsTrigger value="suggest" disabled={!hasProfile}>轻提示</TabsTrigger>
                <TabsTrigger value="auto_apply" disabled={!hasProfile}>自动回改</TabsTrigger>
                <TabsTrigger value="off">关闭</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>

          {(semanticMode !== "off" || !hasProfile) && (
            <SettingsRow title="L3 语境纠错节点">
              <div className="flex items-center gap-2">
                {profiles.length > 0 && (
                  <select
                    aria-label="L3 语境纠错节点"
                    value={hasProfile ? selectedProfile : ""}
                    onChange={(e) => onSemanticProfileChange(e.target.value)}
                    className="h-8 max-w-[200px] rounded-[7px] border border-white/[0.1] bg-[#121214] px-2.5 font-mono text-[12px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none cursor-pointer"
                  >
                    {!hasProfile && <option value="" disabled>请选择节点</option>}
                    {profiles.map((p) => (
                      <option key={p} value={p} className="bg-[#19191c] text-[#ececee]">
                        {p}
                      </option>
                    ))}
                  </select>
                )}
                <button
                  type="button"
                  onClick={() => onNavigate("models")}
                  className="h-8 rounded-[7px] border border-white/[0.1] bg-white/[0.03] px-2.5 text-[12px] text-[#d4d4d8] hover:bg-white/[0.07] hover:text-white transition-colors cursor-pointer"
                >
                  配置
                </button>
              </div>
            </SettingsRow>
          )}
        </SettingsGroup>
      </SettingsSection>

      {/* Connected System Summary (macOS Settings disclosure rows) */}
      <SettingsSection title="引擎与状态">
        <SettingsGroup>
          <button
            type="button"
            onClick={() => onNavigate("models")}
            className="flex w-full items-center justify-between gap-4 px-4 py-3 text-left transition-colors hover:bg-white/[0.03] cursor-pointer"
          >
            <div>
              <div className="text-[13px] font-medium text-[#ececee]">AI 推理引擎</div>
              <div className="mt-0.5 text-[12px] text-[#8b8b96]">
                切换内置本地小模型、外部 Ollama 或纯离线模式
              </div>
            </div>
            <div className="flex items-center gap-1.5 text-[12px] text-[#9a9aa4]">
              <span className="font-mono">{activeLlmLabel}</span>
              <ChevronRight className="h-4 w-4 text-[#63636e]" />
            </div>
          </button>

          <button
            type="button"
            onClick={() => onNavigate("theme")}
            className="flex w-full items-center justify-between gap-4 px-4 py-3 text-left transition-colors hover:bg-white/[0.03] cursor-pointer"
          >
            <div>
              <div className="text-[13px] font-medium text-[#ececee]">悬浮胶囊外观</div>
              <div className="mt-0.5 text-[12px] text-[#8b8b96]">
                自定义候选条配色预设、字号大小与圆角
              </div>
            </div>
            <div className="flex items-center gap-1.5 text-[12px] text-[#9a9aa4]">
              <span>调整主题</span>
              <ChevronRight className="h-4 w-4 text-[#63636e]" />
            </div>
          </button>

          <button
            type="button"
            onClick={() => onNavigate("diagnostics")}
            className="flex w-full items-center justify-between gap-4 px-4 py-3 text-left transition-colors hover:bg-white/[0.03] cursor-pointer"
          >
            <div>
              <div className="text-[13px] font-medium text-[#ececee]">词库与环境健康度</div>
              <div className="mt-0.5 text-[12px] text-[#8b8b96]">
                拼音引擎：{status?.pinyin_engine || "librime"} · 方案：{config?.rime_schema || "rime_ice"}
              </div>
            </div>
            <div className="flex items-center gap-2 text-[12px] text-[#9a9aa4]">
              <span className="flex items-center gap-1.5">
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    !status
                      ? "bg-red-400"
                      : doctor?.ok !== false
                        ? "bg-emerald-400"
                        : "bg-amber-400"
                  }`}
                />
                {!status
                  ? "服务离线"
                  : totalChecks > 0
                    ? `${okChecks}/${totalChecks} 项正常`
                    : "运行正常"}
              </span>
              <ChevronRight className="h-4 w-4 text-[#63636e]" />
            </div>
          </button>
        </SettingsGroup>
      </SettingsSection>

      {/* Essential Shortcuts */}
      <SettingsSection
        title="常用快捷键"
        action={<span className="text-[11.5px] text-[#757580]">密码框与终端自动直通，无需手动切换</span>}
      >
        <SettingsGroup>
          {[
            {
              title: "切换下一个候选词",
              desc: "自动上屏结果不合心意时，顺次切换候选并记住偏好",
              keys: ["Tab"],
            },
            {
              title: "撤销并翻转中 / 英文",
              desc: "误转中文或英文时一键还原并翻转语言",
              keys: ["Alt", "⌫"],
            },
            {
              title: "采纳语境纠错建议",
              desc: "光标旁出现语义建议胶囊时一键原地替换",
              keys: ["Alt", "↵"],
            },
          ].map((item) => (
            <SettingsRow key={item.title} title={item.title} description={item.desc}>
              <div className="flex items-center gap-1">
                {item.keys.map((k, idx) => (
                  <span key={k} className="inline-flex items-center gap-1">
                    {idx > 0 && <span className="text-[11px] text-[#686872]">+</span>}
                    <kbd className="kbd-cap">{k}</kbd>
                  </span>
                ))}
              </div>
            </SettingsRow>
          ))}
        </SettingsGroup>
      </SettingsSection>
    </div>
  );
}
