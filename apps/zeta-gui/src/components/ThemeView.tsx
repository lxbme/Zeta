import { useState } from "react";
import { Check, ChevronDown, ChevronRight, Moon, RotateCcw, Save, Sun } from "lucide-react";
import { THEME_PRESETS } from "../api";
import type { ThemeConfig } from "../types";
import { CapsulePreview } from "./CapsulePreview";
import { Button } from "./ui/button";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Slider } from "./ui/slider";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  theme: ThemeConfig;
  dirty: boolean;
  saving: boolean;
  onChange: (next: ThemeConfig) => void;
  onSave: (next: ThemeConfig) => void;
  onRevert: () => void;
}

const PRESET_LABELS: Record<string, string> = {
  "macos-light": "macOS 浅色",
  "macos-dark": "macOS 深色",
  "catppuccin-mocha": "Catppuccin Mocha",
  "catppuccin-latte": "Catppuccin Latte",
  "tokyo-night": "Tokyo Night",
  "minimal-light": "极简浅白",
};

const COLOR_FIELDS: Array<{ key: keyof ThemeConfig; label: string; desc: string }> = [
  { key: "background", label: "胶囊背景色", desc: "支持 8 位 RGBA Hex 透明度" },
  { key: "border_color", label: "描边边框色", desc: "1px 细边框颜色" },
  { key: "text_color", label: "主文本色", desc: "候选词与正文颜色" },
  { key: "muted_color", label: "次级提示色", desc: "序号与辅助标识颜色" },
  { key: "accent_color", label: "高亮主题色", desc: "选中候选与流式图标色调" },
  { key: "accent_text_color", label: "高亮反白色", desc: "选中项内部文字颜色" },
  { key: "semantic_accent_color", label: "语义建议色", desc: "异步语义纠偏徽标色调" },
  { key: "keycap_bg", label: "键帽填充色", desc: "Tab / Alt ↵ 键帽底色" },
];

type PreviewMode = "all" | "candidates" | "stream" | "semantic";

export function ThemeView({ theme, dirty, saving, onChange, onSave, onRevert }: Props) {
  const [lightBackdrop, setLightBackdrop] = useState(false);
  const [previewMode, setPreviewMode] = useState<PreviewMode>("all");
  const [showColors, setShowColors] = useState(false);

  const patch = <K extends keyof ThemeConfig>(key: K, value: ThemeConfig[K]) => {
    onChange({ ...theme, [key]: value });
  };

  return (
    <div className="mx-auto max-w-[720px] space-y-6 px-7 py-6">
      {/* Live Capsule Preview Stage */}
      <div className="overflow-hidden rounded-[10px] border border-white/[0.08] bg-[#19191c]">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/[0.07] px-3.5 py-2.5">
          <Tabs value={previewMode} onValueChange={(v) => setPreviewMode(v as PreviewMode)}>
            <TabsList className="h-7.5">
              <TabsTrigger value="all" className="px-2 text-[11.5px]">
                全部预览
              </TabsTrigger>
              <TabsTrigger value="candidates" className="px-2 text-[11.5px]">
                候选条
              </TabsTrigger>
              <TabsTrigger value="stream" className="px-2 text-[11.5px]">
                流式提示
              </TabsTrigger>
              <TabsTrigger value="semantic" className="px-2 text-[11.5px]">
                语境建议
              </TabsTrigger>
            </TabsList>
          </Tabs>

          <div className="flex items-center gap-1.5">
            <Button size="xs" variant="ghost" onClick={() => setLightBackdrop((v) => !v)}>
              {lightBackdrop ? <Moon className="h-3.5 w-3.5" /> : <Sun className="h-3.5 w-3.5" />}
              {lightBackdrop ? "暗色底" : "浅色底"}
            </Button>
            {dirty && (
              <Button size="xs" variant="ghost" onClick={onRevert}>
                <RotateCcw className="h-3 w-3" />
                还原
              </Button>
            )}
            <Button size="xs" onClick={() => onSave(theme)} disabled={saving}>
              <Save className="h-3 w-3" />
              {saving ? "保存中..." : dirty ? "保存修改" : "保存并热重载"}
            </Button>
          </div>
        </div>

        <div
          className={`flex min-h-[164px] flex-col items-center justify-center gap-3.5 px-6 py-7 transition-colors ${
            lightBackdrop ? "bg-[#e5e7eb] text-zinc-900" : "bg-[#111113] text-zinc-100"
          }`}
          style={{
            backgroundImage: lightBackdrop
              ? "radial-gradient(rgba(0,0,0,0.09) 1px, transparent 1px)"
              : "radial-gradient(rgba(255,255,255,0.065) 1px, transparent 1px)",
            backgroundSize: "16px 16px",
          }}
        >
          {(previewMode === "all" || previewMode === "candidates") && (
            <CapsulePreview theme={theme} variant="candidates" />
          )}
          {(previewMode === "all" || previewMode === "stream") && (
            <CapsulePreview theme={theme} variant="stream" />
          )}
          {(previewMode === "all" || previewMode === "semantic") && (
            <CapsulePreview theme={theme} variant="semantic" />
          )}
        </div>
      </div>

      {/* Compact Preset Picker inside ONE Grouped Container */}
      <SettingsSection title="配色预设">
        <SettingsGroup className="divide-y-0 p-2">
          <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3">
            {Object.entries(THEME_PRESETS).map(([name, preset]) => {
              const active = theme.preset === name;
              return (
                <button
                  key={name}
                  type="button"
                  onClick={() => onChange({ ...preset })}
                  className={`flex items-center justify-between gap-2 rounded-[7px] px-2.5 py-2 text-left transition-colors cursor-pointer ${
                    active
                      ? "bg-[#28282d] text-white"
                      : "text-[#a1a1aa] hover:bg-white/[0.04] hover:text-[#ececee]"
                  }`}
                >
                  <span className="flex items-center gap-2 min-w-0">
                    <span className="flex items-center -space-x-1 shrink-0">
                      <span
                        className="h-3.5 w-3.5 rounded-full border border-white/20"
                        style={{ backgroundColor: preset.background.slice(0, 7) }}
                      />
                      <span
                        className="h-3.5 w-3.5 rounded-full border border-white/20"
                        style={{ backgroundColor: preset.accent_color }}
                      />
                    </span>
                    <span className="text-[12px] font-medium truncate">
                      {PRESET_LABELS[name] ?? name}
                    </span>
                  </span>
                  {active && <Check className="h-3.5 w-3.5 shrink-0 text-[#3b82f6]" />}
                </button>
              );
            })}
          </div>
        </SettingsGroup>
      </SettingsSection>

      {/* Typography & Dimensions Rows (Classic macOS Slider Rows) */}
      <SettingsSection title="尺寸、圆角与停留时长">
        <SettingsGroup>
          {[
            { key: "font_size" as const, label: "候选字号", min: 10, max: 18, step: 0.5, unit: "pt" },
            { key: "border_radius" as const, label: "胶囊圆角", min: 0, max: 20, step: 1, unit: "px" },
            { key: "padding_x" as const, label: "水平内边距", min: 4, max: 22, step: 1, unit: "px" },
            { key: "padding_y" as const, label: "垂直内边距", min: 3, max: 14, step: 0.5, unit: "px" },
            { key: "item_gap" as const, label: "候选间距", min: 4, max: 20, step: 1, unit: "px" },
            { key: "hint_timeout_ms" as const, label: "流式提示停留", min: 1000, max: 8000, step: 200, unit: "ms" },
            {
              key: "semantic_hint_timeout_ms" as const,
              label: "语境建议停留",
              min: 2000,
              max: 12000,
              step: 500,
              unit: "ms",
            },
          ].map((s) => (
            <SettingsRow key={s.key} title={s.label}>
              <div className="flex items-center gap-3 w-56">
                <Slider
                  value={[Number(theme[s.key])]}
                  min={s.min}
                  max={s.max}
                  step={s.step}
                  onValueChange={([v]) => patch(s.key, v)}
                />
                <span className="w-16 text-right font-mono text-[11.5px] text-[#9a9aa4] tabular-nums shrink-0">
                  {theme[s.key]} {s.unit}
                </span>
              </div>
            </SettingsRow>
          ))}

          <SettingsRow title="字体栈" description="按顺序回退系统已安装的字体">
            <input
              type="text"
              value={theme.font_family}
              onChange={(e) => patch("font_family", e.target.value)}
              className="h-8 w-64 rounded-[7px] border border-white/[0.1] bg-[#121214] px-2.5 font-mono text-[11.5px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none"
            />
          </SettingsRow>
        </SettingsGroup>
      </SettingsSection>

      {/* Collapsible Advanced RGBA Color Overrides */}
      <SettingsSection title="高级色彩微调">
        <SettingsGroup>
          <button
            type="button"
            onClick={() => setShowColors((v) => !v)}
            className="flex w-full items-center justify-between px-4 py-3 text-left transition-colors hover:bg-white/[0.03] cursor-pointer"
          >
            <div>
              <div className="text-[13px] font-medium text-[#ececee]">自定义 RGBA 颜色值</div>
              <div className="mt-0.5 text-[12px] text-[#8b8b96]">
                微调背景、描边、主文本、高亮色与键帽底色（共 8 项）
              </div>
            </div>
            <span className="flex items-center gap-1 text-[12px] text-[#8f8f99]">
              {showColors ? "收起" : "展开"}
              {showColors ? <ChevronDown className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
            </span>
          </button>

          {showColors &&
            COLOR_FIELDS.map(({ key, label, desc }) => {
              const val = String(theme[key]);
              const hex6 = val.startsWith("#") ? val.slice(0, 7) : "#1e1e2e";
              return (
                <SettingsRow key={key} title={label} description={desc} className="py-2.5">
                  <div className="flex items-center gap-2">
                    <input
                      type="color"
                      value={hex6.length === 7 ? hex6 : "#1e1e2e"}
                      onChange={(e) => {
                        const alpha = val.length === 9 ? val.slice(7) : "";
                        patch(key, `${e.target.value}${alpha}` as ThemeConfig[typeof key]);
                      }}
                      className="h-6.5 w-6.5 cursor-pointer rounded border border-white/15 bg-transparent p-0"
                    />
                    <input
                      type="text"
                      value={val}
                      onChange={(e) => patch(key, e.target.value as ThemeConfig[typeof key])}
                      className="h-7.5 w-24 rounded-[6px] border border-white/[0.1] bg-[#121214] px-2 font-mono text-[11.5px] text-[#ececee] focus:border-[#3b82f6] focus:outline-none"
                    />
                  </div>
                </SettingsRow>
              );
            })}
        </SettingsGroup>
      </SettingsSection>
    </div>
  );
}
