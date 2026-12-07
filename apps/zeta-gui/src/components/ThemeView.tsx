import { useState } from "react";
import { Check, Moon, Save, Sun } from "lucide-react";
import { THEME_PRESETS } from "../api";
import type { ThemeConfig } from "../types";
import { CapsulePreview } from "./CapsulePreview";
import { Button } from "./ui/button";
import { Slider } from "./ui/slider";

interface Props {
  theme: ThemeConfig;
  saving: boolean;
  onChange: (next: ThemeConfig) => void;
  onSave: (next: ThemeConfig) => void;
}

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

export function ThemeView({ theme, saving, onChange, onSave }: Props) {
  const [lightBackdrop, setLightBackdrop] = useState(false);

  const patch = <K extends keyof ThemeConfig>(key: K, value: ThemeConfig[K]) => {
    onChange({ ...theme, [key]: value });
  };

  return (
    <div className="flex flex-col">
      {/* Live Floating Capsule Stage */}
      <div
        className={`relative border-b border-zinc-800/80 px-6 py-8 transition-colors ${
          lightBackdrop
            ? "bg-zinc-200 text-zinc-900"
            : "bg-[#0d0d10] text-zinc-100"
        }`}
        style={{
          backgroundImage: lightBackdrop
            ? "radial-gradient(rgba(0,0,0,0.09) 1px, transparent 1px)"
            : "radial-gradient(rgba(255,255,255,0.07) 1px, transparent 1px)",
          backgroundSize: "16px 16px",
        }}
      >
        <div className="flex items-center justify-between mb-6">
          <div>
            <div
              className={`text-xs font-medium ${
                lightBackdrop ? "text-zinc-800" : "text-zinc-200"
              }`}
            >
              实时悬浮胶囊预览（1:1 映射 Wayland Cairo 渲染参数）
            </div>
            <div
              className={`text-[11px] mt-0.5 ${
                lightBackdrop ? "text-zinc-600" : "text-zinc-500"
              }`}
            >
              修改下方参数后点击「保存并热重载」立即写入 ~/.config/zeta/theme.toml
            </div>
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="xs"
              variant="outline"
              className={
                lightBackdrop
                  ? "border-zinc-400 bg-white/80 text-zinc-800 hover:bg-white"
                  : ""
              }
              onClick={() => setLightBackdrop((v) => !v)}
            >
              {lightBackdrop ? <Moon className="w-3 h-3" /> : <Sun className="w-3 h-3" />}
              {lightBackdrop ? "切换暗色桌面" : "切换浅色桌面"}
            </Button>
            <Button size="xs" onClick={() => onSave(theme)} disabled={saving}>
              <Save className="w-3 h-3" />
              {saving ? "保存中..." : "保存并热重载"}
            </Button>
          </div>
        </div>

        <div className="flex flex-col items-center gap-3.5">
          <CapsulePreview theme={theme} variant="candidates" />
          <CapsulePreview theme={theme} variant="semantic" />
        </div>
      </div>

      {/* Preset Strip */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 border-b border-zinc-800/80">
        <div>
          <div className="text-xs font-medium text-zinc-200">内置预设方案</div>
          <div className="text-[11px] text-zinc-500 mt-0.5">一键切换配色体系，随后可继续微调</div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {Object.entries(THEME_PRESETS).map(([name, preset]) => {
            const active = theme.preset === name;
            return (
              <button
                key={name}
                type="button"
                onClick={() => onChange({ ...preset })}
                className={`inline-flex items-center gap-2 rounded-md border px-2.5 py-1.5 text-xs transition-colors cursor-pointer ${
                  active
                    ? "border-zinc-500 bg-zinc-900 text-zinc-50"
                    : "border-zinc-800 bg-transparent text-zinc-400 hover:border-zinc-700 hover:text-zinc-200"
                }`}
              >
                <span className="flex items-center -space-x-1">
                  <span
                    className="h-3 w-3 rounded-full border border-white/20"
                    style={{ background: preset.background.slice(0, 7) }}
                  />
                  <span
                    className="h-3 w-3 rounded-full border border-white/20"
                    style={{ background: preset.accent_color }}
                  />
                </span>
                <span className="font-mono text-[11px]">{name}</span>
                {active && <Check className="w-3 h-3 text-zinc-200" />}
              </button>
            );
          })}
        </div>
      </div>

      {/* Two-Column Hairline Property Editor */}
      <div className="grid grid-cols-1 lg:grid-cols-2 divide-y lg:divide-y-0 lg:divide-x divide-zinc-800/80">
        {/* Colors */}
        <div className="divide-y divide-zinc-800/60">
          <div className="px-5 py-2.5 text-[11px] font-medium text-zinc-500 bg-zinc-900/30">
            色彩参数
          </div>
          {COLOR_FIELDS.map(({ key, label, desc }) => {
            const val = String(theme[key]);
            const hex6 = val.startsWith("#") ? val.slice(0, 7) : "#1e1e2e";
            return (
              <div key={key} className="flex items-center justify-between gap-3 px-5 py-2.5">
                <div>
                  <div className="text-xs text-zinc-200">{label}</div>
                  <div className="text-[10px] text-zinc-500">{desc}</div>
                </div>
                <div className="flex items-center gap-2">
                  <input
                    type="color"
                    value={hex6.length === 7 ? hex6 : "#1e1e2e"}
                    onChange={(e) => {
                      const alpha = val.length === 9 ? val.slice(7) : "";
                      patch(key, `${e.target.value}${alpha}` as ThemeConfig[typeof key]);
                    }}
                    className="h-6 w-6 cursor-pointer rounded border border-zinc-700 bg-transparent p-0"
                  />
                  <input
                    type="text"
                    value={val}
                    onChange={(e) => patch(key, e.target.value as ThemeConfig[typeof key])}
                    className="h-7 w-24 rounded border border-zinc-800 bg-zinc-950 px-2 font-mono text-[11px] text-zinc-200 focus:border-zinc-600 focus:outline-none"
                  />
                </div>
              </div>
            );
          })}
        </div>

        {/* Typography & Geometry */}
        <div className="divide-y divide-zinc-800/60">
          <div className="px-5 py-2.5 text-[11px] font-medium text-zinc-500 bg-zinc-900/30">
            排版、圆角与留白
          </div>

          <div className="px-5 py-3 flex items-center justify-between gap-4">
            <div className="shrink-0">
              <div className="text-xs text-zinc-200">字体族</div>
              <div className="text-[10px] text-zinc-500">Pango / CoreText 字体栈</div>
            </div>
            <input
              type="text"
              value={theme.font_family}
              onChange={(e) => patch("font_family", e.target.value)}
              className="h-7 w-56 rounded border border-zinc-800 bg-zinc-950 px-2.5 font-mono text-[11px] text-zinc-200 focus:border-zinc-600 focus:outline-none"
            />
          </div>

          {[
            { key: "font_size" as const, label: "候选字号", min: 10, max: 18, step: 0.5, unit: "pt" },
            { key: "border_radius" as const, label: "胶囊圆角", min: 0, max: 20, step: 1, unit: "px" },
            { key: "padding_x" as const, label: "水平内边距", min: 6, max: 22, step: 1, unit: "px" },
            { key: "padding_y" as const, label: "垂直内边距", min: 3, max: 14, step: 0.5, unit: "px" },
            { key: "item_gap" as const, label: "候选间距", min: 4, max: 20, step: 1, unit: "px" },
            { key: "hint_timeout_ms" as const, label: "流式提示停留", min: 1000, max: 8000, step: 200, unit: "ms" },
            {
              key: "semantic_hint_timeout_ms" as const,
              label: "语义建议停留",
              min: 2000,
              max: 12000,
              step: 500,
              unit: "ms",
            },
          ].map((s) => (
            <div key={s.key} className="px-5 py-3 space-y-2">
              <div className="flex items-center justify-between text-xs">
                <span className="text-zinc-300">{s.label}</span>
                <span className="font-mono text-[11px] text-zinc-400 tabular-nums">
                  {theme[s.key]} {s.unit}
                </span>
              </div>
              <Slider
                value={[Number(theme[s.key])]}
                min={s.min}
                max={s.max}
                step={s.step}
                onValueChange={([v]) => patch(s.key, v)}
              />
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
