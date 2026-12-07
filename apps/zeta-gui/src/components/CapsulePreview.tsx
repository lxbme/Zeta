import React from "react";
import { Check, ChevronLeft, ChevronRight, Sparkles, Zap } from "lucide-react";
import type { ThemeConfig } from "../types";

interface Props {
  theme: ThemeConfig;
  variant?: "candidates" | "semantic" | "stream";
}

function Keycap({ label, theme }: { label: string; theme: ThemeConfig }) {
  return (
    <span
      className="inline-flex h-5 items-center justify-center font-medium leading-none select-none"
      style={{
        backgroundColor: theme.keycap_bg,
        border: `0.8px solid ${theme.keycap_border}`,
        color: theme.text_color,
        borderRadius: 5,
        fontSize: Math.max(9.5, theme.badge_font_size - 0.5),
        padding: "0 6.5px",
      }}
    >
      {label}
    </span>
  );
}

function IconBadge({ color, children }: { color: string; children: React.ReactNode }) {
  return (
    <span
      className="inline-flex items-center justify-center shrink-0"
      style={{
        width: 20,
        height: 20,
        borderRadius: 5.5,
        backgroundColor: `${color.slice(0, 7)}2b`,
        border: `0.75px solid ${color.slice(0, 7)}55`,
        color: color.slice(0, 7),
      }}
    >
      {children}
    </span>
  );
}

function ZetaMonogram() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none">
      <path
        d="M1.5 1.8H8.5L1.5 8.2H8.5"
        stroke="currentColor"
        strokeWidth="1.65"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function VectorArrow({ color }: { color: string }) {
  return (
    <svg width="14" height="12" viewBox="0 0 14 12" fill="none" className="shrink-0 opacity-85">
      <path
        d="M1.5 6H12.5M9.4 3.1L12.5 6L9.4 8.9"
        stroke={color.slice(0, 7)}
        strokeWidth="1.35"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/**
 * 1:1 live interactive preview mirroring `frontends/zeta-wayland/src/popup.rs` (macOS IME aesthetic).
 */
export const CapsulePreview: React.FC<Props> = ({ theme, variant = "candidates" }) => {
  const basePanelStyle: React.CSSProperties = {
    backgroundColor: theme.background,
    border: `${Math.max(0.8, theme.border_width)}px solid ${theme.border_color}`,
    borderRadius: `${theme.border_radius}px`,
    padding: `${theme.padding_y}px ${theme.padding_x}px`,
    fontFamily: theme.font_family,
    fontSize: `${theme.font_size}px`,
    color: theme.text_color,
    gap: `${Math.max(5, theme.item_gap)}px`,
    boxShadow: "0 10px 26px rgba(0, 0, 0, 0.36), inset 0 0.75px 0 rgba(255, 255, 255, 0.08)",
  };

  if (variant === "stream") {
    return (
      <div className="inline-flex h-9 items-center" style={basePanelStyle}>
        <IconBadge color={theme.accent_color}>
          <Zap className="w-3 h-3 fill-current" />
        </IconBadge>
        <span className="font-semibold leading-none">上传到 Github</span>
        <span className="h-3.5 w-px opacity-80" style={{ backgroundColor: theme.border_color }} />
        <Keycap label="Tab" theme={theme} />
        <span className="leading-none" style={{ color: theme.muted_color }}>
          上传到 GitHub
        </span>
        <Keycap label="Alt ⌫" theme={theme} />
      </div>
    );
  }

  if (variant === "semantic") {
    return (
      <div className="flex flex-wrap items-center justify-center gap-3">
        <div
          className="inline-flex h-9 items-center"
          style={{
            ...basePanelStyle,
            border: `${Math.max(0.8, theme.border_width)}px solid ${theme.semantic_accent_color.slice(0, 7)}8c`,
          }}
        >
          <IconBadge color={theme.semantic_accent_color}>
            <Sparkles className="w-3 h-3" />
          </IconBadge>
          <span className="line-through opacity-75 leading-none" style={{ color: theme.muted_color }}>
            无赶方案
          </span>
          <VectorArrow color={theme.semantic_accent_color} />
          <span className="font-semibold leading-none" style={{ color: theme.semantic_accent_color }}>
            无感方案
          </span>
          <span className="h-3.5 w-px opacity-80" style={{ backgroundColor: theme.border_color }} />
          <Keycap label="Alt ↵" theme={theme} />
        </div>

        <div
          className="inline-flex h-9 items-center"
          style={{
            ...basePanelStyle,
            border: `${Math.max(0.8, theme.border_width)}px solid ${theme.semantic_accent_color.slice(0, 7)}8c`,
          }}
        >
          <IconBadge color={theme.semantic_accent_color}>
            <Check className="w-3 h-3 stroke-[2.5]" />
          </IconBadge>
          <span className="line-through opacity-75 leading-none" style={{ color: theme.muted_color }}>
            无赶方案
          </span>
          <VectorArrow color={theme.semantic_accent_color} />
          <span className="font-semibold leading-none">无感方案</span>
          <span className="h-3.5 w-px opacity-80" style={{ backgroundColor: theme.border_color }} />
          <Keycap label="Alt ⌫" theme={theme} />
        </div>
      </div>
    );
  }

  const candidates = ["意见撤回", "一件撤回", "一间撤回", "一键撤回", "一箭撤回"];
  return (
    <div className="inline-flex items-center max-w-full overflow-x-auto" style={basePanelStyle}>
      <IconBadge color={theme.accent_color}>
        <ZetaMonogram />
      </IconBadge>
      <div className="inline-flex items-center gap-0.5">
        {candidates.map((cand, idx) => {
          const selected = idx === 3;
          return (
            <span
              key={cand}
              className="inline-flex h-[26px] items-baseline gap-1 px-2 whitespace-nowrap"
              style={
                selected
                  ? {
                      backgroundColor: theme.accent_color,
                      color: theme.accent_text_color,
                      borderRadius: Math.max(5, Math.min(7, theme.border_radius - 4)),
                      fontWeight: 500,
                      lineHeight: "26px",
                    }
                  : { lineHeight: "26px" }
              }
            >
              <span
                style={{
                  fontSize: theme.badge_font_size,
                  color: selected ? `${theme.accent_text_color}cc` : theme.muted_color,
                  fontWeight: 500,
                }}
              >
                {idx + 1}
              </span>
              <span>{cand}</span>
            </span>
          );
        })}
      </div>
      <span className="h-3.5 w-px opacity-80" style={{ backgroundColor: theme.border_color }} />
      <div className="inline-flex items-center gap-0.5" style={{ color: theme.muted_color }}>
        <ChevronLeft className="w-3 h-3 opacity-80" />
        <span className="px-0.5 tabular-nums" style={{ fontSize: theme.badge_font_size }}>
          1/3
        </span>
        <ChevronRight className="w-3 h-3 opacity-80" />
      </div>
    </div>
  );
};
