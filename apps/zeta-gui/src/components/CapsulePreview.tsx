import React from "react";
import { Check, List, Sparkles, Zap } from "lucide-react";
import type { ThemeConfig } from "../types";

interface Props {
  theme: ThemeConfig;
}

function Keycap({ label, theme }: { label: string; theme: ThemeConfig }) {
  return (
    <span
      className="inline-flex items-center justify-center font-semibold leading-none select-none"
      style={{
        backgroundColor: theme.keycap_bg,
        border: `1px solid ${theme.keycap_border}`,
        boxShadow: `0 1.5px 0 ${theme.keycap_border}`,
        color: theme.text_color,
        borderRadius: 4.5,
        fontSize: Math.max(9.5, theme.badge_font_size - 0.5),
        padding: label.length === 1 ? "2.5px 6px" : "2.5px 6.5px",
      }}
    >
      {label}
    </span>
  );
}

function IconBadge({
  color,
  children,
}: {
  color: string;
  children: React.ReactNode;
}) {
  return (
    <span
      className="inline-flex items-center justify-center shrink-0"
      style={{
        width: 21,
        height: 21,
        borderRadius: 6,
        backgroundColor: `${color.slice(0, 7)}2e`,
        border: `1px solid ${color.slice(0, 7)}66`,
        color: color.slice(0, 7),
      }}
    >
      {children}
    </span>
  );
}

function VectorArrow({ color }: { color: string }) {
  return (
    <svg width="16" height="12" viewBox="0 0 16 12" fill="none" className="shrink-0 opacity-85">
      <path
        d="M1.5 6H14M10.5 2.75L14 6L10.5 9.25"
        stroke={color.slice(0, 7)}
        strokeWidth="1.45"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/**
 * 1:1 live interactive preview mirroring `frontends/zeta-wayland/src/popup.rs`
 * (Cairo vector icon badges, Kbd keycaps, vector arrows, and rounded capsule geometry).
 */
export const CapsulePreview: React.FC<Props> = ({ theme }) => {
  const baseCapsuleStyle: React.CSSProperties = {
    backgroundColor: theme.background,
    border: `${theme.border_width}px solid ${theme.border_color}`,
    borderRadius: `${theme.border_radius}px`,
    padding: `${theme.padding_y}px ${theme.padding_x}px`,
    fontFamily: theme.font_family,
    fontSize: `${theme.font_size}px`,
    color: theme.text_color,
    gap: `${Math.max(6, theme.item_gap * 0.75)}px`,
  };

  const candidates = ["意见撤回", "一件撤回", "一间撤回", "一键撤回", "一箭撤回"];

  return (
    <div className="rounded-xl border border-[#313244] bg-[radial-gradient(circle_at_top_left,#1e1e2e,#11111b)] p-6 space-y-5">
      <div className="text-xs font-medium uppercase tracking-wider text-[#7f849c]">
        1:1 实时悬浮胶囊预览（保存后 ~2 秒热生效）
      </div>

      {/* 1. Stream post-replace hint */}
      <div className="space-y-1.5">
        <div className="text-[11px] text-[#6c7086]">流式替换提示</div>
        <div className="inline-flex items-center" style={baseCapsuleStyle}>
          <IconBadge color={theme.accent_color}>
            <Zap className="w-3 h-3 fill-current" />
          </IconBadge>
          <span className="font-semibold">上传到 Github</span>
          <span className="h-4 w-px opacity-50" style={{ backgroundColor: theme.border_color }} />
          <Keycap label="Tab" theme={theme} />
          <span style={{ color: theme.muted_color }}>上传到 GitHub</span>
          <Keycap label="Alt ⌫" theme={theme} />
        </div>
      </div>

      {/* 2. Semantic suggestion capsule */}
      <div className="space-y-1.5">
        <div className="text-[11px] text-[#6c7086]">异步语义建议（零轮询绿框推送）</div>
        <div className="flex flex-wrap items-center gap-3">
          <div
            className="inline-flex items-center"
            style={{
              ...baseCapsuleStyle,
              border: `${theme.border_width}px solid ${theme.semantic_accent_color.slice(0, 7)}bf`,
            }}
          >
            <IconBadge color={theme.semantic_accent_color}>
              <Sparkles className="w-3 h-3" />
            </IconBadge>
            <span className="line-through opacity-75" style={{ color: theme.muted_color }}>
              无赶方案
            </span>
            <VectorArrow color={theme.semantic_accent_color} />
            <span className="font-semibold" style={{ color: theme.semantic_accent_color }}>
              无感方案
            </span>
            <span className="h-4 w-px opacity-50" style={{ backgroundColor: theme.border_color }} />
            <Keycap label="Alt ↵" theme={theme} />
          </div>

          <div
            className="inline-flex items-center"
            style={{
              ...baseCapsuleStyle,
              border: `${theme.border_width}px solid ${theme.semantic_accent_color.slice(0, 7)}bf`,
            }}
          >
            <IconBadge color={theme.semantic_accent_color}>
              <Check className="w-3 h-3 stroke-[2.5]" />
            </IconBadge>
            <span className="line-through opacity-75" style={{ color: theme.muted_color }}>
              无赶方案
            </span>
            <VectorArrow color={theme.semantic_accent_color} />
            <span className="font-semibold">无感方案</span>
            <span className="h-4 w-px opacity-50" style={{ backgroundColor: theme.border_color }} />
            <Keycap label="Alt ⌫" theme={theme} />
          </div>
        </div>
      </div>

      {/* 3. Tab candidate bar */}
      <div className="space-y-1.5">
        <div className="text-[11px] text-[#6c7086]">Tab 水平候选条</div>
        <div className="inline-flex items-center max-w-full overflow-x-auto" style={baseCapsuleStyle}>
          <IconBadge color={theme.accent_color}>
            <List className="w-3 h-3" />
          </IconBadge>
          {candidates.map((cand, idx) => {
            const selected = idx === 3;
            return (
              <span
                key={cand}
                className="inline-flex items-center gap-1.5 px-2 py-0.5 whitespace-nowrap"
                style={
                  selected
                    ? {
                        backgroundColor: theme.accent_color,
                        color: theme.accent_text_color,
                        borderRadius: Math.max(5, theme.border_radius - 3.5),
                        fontWeight: 600,
                      }
                    : undefined
                }
              >
                <span
                  style={{
                    fontSize: theme.badge_font_size,
                    color: selected ? theme.accent_text_color : theme.muted_color,
                    fontWeight: 600,
                  }}
                >
                  {idx + 1}
                </span>
                <span>{cand}</span>
              </span>
            );
          })}
          <span className="h-4 w-px opacity-50" style={{ backgroundColor: theme.border_color }} />
          <span style={{ fontSize: theme.badge_font_size, color: theme.muted_color }}>1/3</span>
          <div className="inline-flex items-center gap-1">
            <Keycap label="-" theme={theme} />
            <Keycap label="=" theme={theme} />
          </div>
        </div>
      </div>
    </div>
  );
};
