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
        backgroundColor: `${color.slice(0, 7)}21`,
        color: color.slice(0, 7),
      }}
    >
      {children}
    </span>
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
 * 1:1 live interactive preview mirroring `frontends/zeta-wayland/src/popup.rs` (exact macOS IME).
 */
export const CapsulePreview: React.FC<Props> = ({ theme, variant = "candidates" }) => {
  const inset = Math.max(3.5, Math.min(6, theme.padding_y));
  const outerRadius = Math.max(8, Math.min(14, theme.border_radius));
  const innerRadius = Math.max(5, outerRadius - inset);

  const hintPanelStyle: React.CSSProperties = {
    backgroundColor: theme.background,
    border: `${Math.max(0.8, theme.border_width)}px solid ${theme.border_color}`,
    borderRadius: `${outerRadius}px`,
    padding: `${inset}px ${inset + 5}px`,
    fontFamily: theme.font_family,
    fontSize: `${theme.font_size}px`,
    color: theme.text_color,
    gap: `${Math.max(5, theme.item_gap)}px`,
    boxShadow: "0 6px 20px rgba(0, 0, 0, 0.14)",
  };

  if (variant === "stream") {
    return (
      <div className="inline-flex h-9 items-center" style={hintPanelStyle}>
        <IconBadge color={theme.accent_color}>
          <Zap className="w-3 h-3 fill-current" />
        </IconBadge>
        <span className="font-medium leading-none">上传到 Github</span>
        <span className="h-3.5 w-px opacity-75" style={{ backgroundColor: theme.border_color }} />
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
            ...hintPanelStyle,
            border: `${Math.max(0.8, theme.border_width)}px solid ${theme.semantic_accent_color.slice(0, 7)}80`,
          }}
        >
          <IconBadge color={theme.semantic_accent_color}>
            <Sparkles className="w-3 h-3" />
          </IconBadge>
          <span className="line-through opacity-75 leading-none" style={{ color: theme.muted_color }}>
            无赶方案
          </span>
          <VectorArrow color={theme.semantic_accent_color} />
          <span className="font-medium leading-none" style={{ color: theme.semantic_accent_color }}>
            无感方案
          </span>
          <span className="h-3.5 w-px opacity-75" style={{ backgroundColor: theme.border_color }} />
          <Keycap label="Alt ↵" theme={theme} />
        </div>

        <div
          className="inline-flex h-9 items-center"
          style={{
            ...hintPanelStyle,
            border: `${Math.max(0.8, theme.border_width)}px solid ${theme.semantic_accent_color.slice(0, 7)}80`,
          }}
        >
          <IconBadge color={theme.semantic_accent_color}>
            <Check className="w-3 h-3 stroke-[2.5]" />
          </IconBadge>
          <span className="line-through opacity-75 leading-none" style={{ color: theme.muted_color }}>
            无赶方案
          </span>
          <VectorArrow color={theme.semantic_accent_color} />
          <span className="font-medium leading-none">无感方案</span>
          <span className="h-3.5 w-px opacity-75" style={{ backgroundColor: theme.border_color }} />
          <Keycap label="Alt ⌫" theme={theme} />
        </div>
      </div>
    );
  }

  const candidates = ["欢迎你下载体验", "欢迎你", "欢迎", "幻影", "寰映"];
  return (
    <div
      className="inline-flex items-center max-w-full overflow-x-auto"
      style={{
        backgroundColor: theme.background,
        border: `${Math.max(0.8, theme.border_width)}px solid ${theme.border_color}`,
        borderRadius: `${outerRadius}px`,
        padding: `${inset}px`,
        fontFamily: theme.font_family,
        fontSize: `${theme.font_size}px`,
        color: theme.text_color,
        gap: "3px",
        boxShadow: "0 6px 20px rgba(0, 0, 0, 0.14)",
      }}
    >
      {candidates.map((cand, idx) => {
        const selected = idx === 0;
        return (
          <span
            key={cand}
            className="inline-flex h-[28px] items-baseline gap-1 px-2.5 whitespace-nowrap"
            style={
              selected
                ? {
                    backgroundColor: theme.accent_color,
                    color: theme.accent_text_color,
                    borderRadius: `${innerRadius}px`,
                    lineHeight: "28px",
                  }
                : { lineHeight: "28px" }
            }
          >
            <span
              style={{
                fontSize: theme.badge_font_size,
                color: selected ? `${theme.accent_text_color}e0` : theme.muted_color,
              }}
            >
              {idx + 1}
            </span>
            <span>{cand}</span>
          </span>
        );
      })}
      <span className="mx-1 h-3 w-px opacity-75" style={{ backgroundColor: theme.border_color }} />
      <span
        className="inline-flex h-[28px] items-center gap-0.5 pr-1 shrink-0 tabular-nums"
        style={{ color: theme.muted_color, fontSize: theme.badge_font_size }}
      >
        <ChevronLeft className="w-3 h-3 opacity-35" />
        <span>1/3</span>
        <ChevronRight className="w-3 h-3 opacity-90" />
      </span>
    </div>
  );
};
