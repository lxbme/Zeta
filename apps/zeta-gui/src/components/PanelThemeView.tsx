import { Check, Moon, Sun } from "lucide-react";
import type { PanelThemeSettings, PanelTintMode } from "../lib/t3Palette";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  panelTheme: PanelThemeSettings;
  capsuleAccentColor: string;
  onChange: (next: PanelThemeSettings) => void;
}

const TINT_SWATCHES = [
  { name: "鼠尾草绿", color: "#4f8f6b" },
  { name: "柔薰衣草", color: "#813d9c" },
  { name: "晴空蓝", color: "#5085fb" },
  { name: "暖琥珀", color: "#b47b2b" },
  { name: "淡玫瑰", color: "#c2506d" },
];

export function PanelThemeView({ panelTheme, capsuleAccentColor, onChange }: Props) {
  const patch = <K extends keyof PanelThemeSettings>(key: K, value: PanelThemeSettings[K]) => {
    onChange({ ...panelTheme, [key]: value });
  };

  return (
    <div className="mx-auto max-w-[720px] space-y-7 px-7 py-6">
      {/* Light / Dark Mode Visual Picker */}
      <SettingsSection title="明暗主题">
        <SettingsGroup>
          <div className="grid grid-cols-1 gap-3.5 p-4 sm:grid-cols-2">
            {[
              {
                id: "light" as const,
                title: "浅色",
                desc: "明亮清爽的日间阅读界面",
                icon: Sun,
                previewBg: "#f7f8fa",
                previewSidebar: "#ebeef4",
                previewCard: "#ffffff",
                previewBorder: "#dfe2e8",
                previewLine: "#181a1f",
                previewMuted: "#d4d4da",
              },
              {
                id: "dark" as const,
                title: "深色",
                desc: "低眩光的夜间专注界面",
                icon: Moon,
                previewBg: "#252527",
                previewSidebar: "#212123",
                previewCard: "#303032",
                previewBorder: "#3e3e41",
                previewLine: "#f4f4f6",
                previewMuted: "#3a3a42",
              },
            ].map((item) => {
              const active = panelTheme.appearance === item.id;
              const Icon = item.icon;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => patch("appearance", item.id)}
                  className={`flex flex-col gap-3 rounded-xl border p-3.5 text-left transition-all cursor-pointer ${
                    active
                      ? "border-primary bg-sidebar-row-selected/55 ring-1 ring-primary/30"
                      : "border-border/60 bg-background/50 hover:bg-sidebar-row-hover/60"
                  }`}
                >
                  {/* Mini window thumbnail */}
                  <div
                    className="flex h-20 w-full overflow-hidden rounded-lg border"
                    style={{
                      backgroundColor: item.previewBg,
                      borderColor: item.previewBorder,
                    }}
                  >
                    <div
                      className="flex w-14 flex-col gap-1.5 border-r p-2"
                      style={{
                        backgroundColor: item.previewSidebar,
                        borderColor: item.previewBorder,
                      }}
                    >
                      <span
                        className="h-2 w-7 rounded-sm opacity-75"
                        style={{ backgroundColor: item.previewLine }}
                      />
                      <span
                        className="h-2 w-9 rounded-sm"
                        style={{ backgroundColor: item.previewMuted }}
                      />
                      <span
                        className="h-2 w-8 rounded-sm"
                        style={{ backgroundColor: item.previewMuted }}
                      />
                    </div>
                    <div className="flex flex-1 flex-col gap-2 p-2.5">
                      <span
                        className="h-2 w-16 rounded-sm opacity-80"
                        style={{ backgroundColor: item.previewLine }}
                      />
                      <div
                        className="flex-1 rounded-md border p-2 space-y-1.5"
                        style={{
                          backgroundColor: item.previewCard,
                          borderColor: item.previewBorder,
                        }}
                      >
                        <span
                          className="block h-1.5 w-20 rounded-sm opacity-70"
                          style={{ backgroundColor: item.previewLine }}
                        />
                        <span
                          className="block h-1.5 w-28 rounded-sm"
                          style={{ backgroundColor: item.previewMuted }}
                        />
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center justify-between">
                    <div className="flex items-center gap-2">
                      <Icon className="size-4 text-foreground" />
                      <div>
                        <div className="text-sm font-medium text-foreground">{item.title}</div>
                        <div className="text-xs text-muted-foreground">{item.desc}</div>
                      </div>
                    </div>
                    {active && <Check className="size-4 shrink-0 text-primary" />}
                  </div>
                </button>
              );
            })}
          </div>
        </SettingsGroup>
      </SettingsSection>

      {/* Surface Tinting */}
      <SettingsSection title="表面着色">
        <SettingsGroup>
          <SettingsRow
            title="界面配色风格"
            description="默认使用中性灰色界面，也可启用基于主题色的柔和淡化表面"
          >
            <Tabs
              value={panelTheme.tintMode}
              onValueChange={(v) => patch("tintMode", v as PanelTintMode)}
            >
              <TabsList>
                <TabsTrigger value="neutral">中性色</TabsTrigger>
                <TabsTrigger value="accent">跟随胶囊色</TabsTrigger>
                <TabsTrigger value="custom">自定义淡色</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>

          {panelTheme.tintMode === "accent" && (
            <SettingsRow
              title="当前胶囊强调色"
              description="自动从「胶囊外观」中的高亮主题色推导侧栏、卡片与描边的淡化色阶"
            >
              <span className="inline-flex items-center gap-2 rounded-lg border border-border/60 bg-background px-2.5 py-1 font-mono text-xs text-foreground">
                <span
                  className="size-3.5 rounded-full border border-border"
                  style={{ backgroundColor: capsuleAccentColor.slice(0, 7) }}
                />
                {capsuleAccentColor.slice(0, 7)}
              </span>
            </SettingsRow>
          )}

          {panelTheme.tintMode === "custom" && (
            <SettingsRow
              title="选择柔和着色基底"
              description="按 OKLCH 算法自动淡化为低饱和表面色，保持文字高对比度"
            >
              <div className="flex flex-wrap items-center gap-2">
                {TINT_SWATCHES.map((sw) => {
                  const selected =
                    panelTheme.customTintColor.toLowerCase() === sw.color.toLowerCase();
                  return (
                    <button
                      key={sw.color}
                      type="button"
                      onClick={() => patch("customTintColor", sw.color)}
                      title={sw.name}
                      className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs transition-colors cursor-pointer ${
                        selected
                          ? "border-primary bg-sidebar-row-selected font-medium text-foreground"
                          : "border-border/60 bg-background text-muted-foreground hover:text-foreground"
                      }`}
                    >
                      <span
                        className="size-3 rounded-full"
                        style={{ backgroundColor: sw.color }}
                      />
                      <span>{sw.name}</span>
                    </button>
                  );
                })}
                <input
                  type="color"
                  value={panelTheme.customTintColor.slice(0, 7)}
                  onChange={(e) => patch("customTintColor", e.target.value)}
                  title="自定义任意颜色"
                  className="h-7 w-7 cursor-pointer rounded-md border border-border bg-transparent p-0.5"
                />
              </div>
            </SettingsRow>
          )}
        </SettingsGroup>
      </SettingsSection>
    </div>
  );
}
