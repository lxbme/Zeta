/**
 * OKLCH surface derivation modeled on `pingdotgg/t3code` (`apps/web/src/themePalette.ts`).
 * Supports neutral surfaces as well as
 * soft accent-tinted palettes derived from Zeta's capsule accent color or preset hues.
 */

export type PanelTintMode = "neutral" | "accent" | "custom";

export interface PanelThemeSettings {
  appearance: "light" | "dark";
  tintMode: PanelTintMode;
  customTintColor: string;
}

export const DEFAULT_PANEL_THEME: PanelThemeSettings = {
  appearance: "light",
  tintMode: "neutral",
  customTintColor: "#4f8f6b",
};

interface Rgb {
  r: number;
  g: number;
  b: number;
}

interface Oklch {
  L: number;
  C: number;
  h: number;
}

function parseHexRgb(hex: string, fallback: Rgb): Rgb {
  const clean = hex.trim().replace(/^#/, "");
  if (clean.length < 6) return fallback;
  const r = Number.parseInt(clean.slice(0, 2), 16);
  const g = Number.parseInt(clean.slice(2, 4), 16);
  const b = Number.parseInt(clean.slice(4, 6), 16);
  if ([r, g, b].some(Number.isNaN)) return fallback;
  return { r, g, b };
}

function srgbToLinear(v: number): number {
  const c = v / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

function linearToSrgb(c: number): number {
  const clamped = Math.min(1, Math.max(0, c));
  const v = clamped <= 0.0031308 ? 12.92 * clamped : 1.055 * clamped ** (1 / 2.4) - 0.055;
  return Math.round(Math.min(255, Math.max(0, v * 255)));
}

function rgbToOklch(rgb: Rgb): Oklch {
  const r = srgbToLinear(rgb.r);
  const g = srgbToLinear(rgb.g);
  const b = srgbToLinear(rgb.b);

  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);

  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const bv = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;

  const C = Math.hypot(a, bv);
  let h = (Math.atan2(bv, a) * 180) / Math.PI;
  if (h < 0) h += 360;
  return { L, C, h };
}

function oklchToRgb(c: Oklch): Rgb {
  const rad = (c.h * Math.PI) / 180;
  const a = c.C * Math.cos(rad);
  const bv = c.C * Math.sin(rad);

  const l_ = c.L + 0.3963377774 * a + 0.2158037573 * bv;
  const m_ = c.L - 0.1055613458 * a - 0.0638541728 * bv;
  const s_ = c.L - 0.0894841775 * a - 1.291485548 * bv;

  const l = l_ * l_ * l_;
  const m = m_ * m_ * m_;
  const s = s_ * s_ * s_;

  const r = +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const b = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;

  return {
    r: linearToSrgb(r),
    g: linearToSrgb(g),
    b: linearToSrgb(b),
  };
}

function toHex(rgb: Rgb): string {
  return `#${rgb.r.toString(16).padStart(2, "0")}${rgb.g.toString(16).padStart(2, "0")}${rgb.b.toString(16).padStart(2, "0")}`;
}

function toCss(c: Oklch): string {
  return toHex(oklchToRgb(c));
}

function relativeLuminance(rgb: Rgb): number {
  return 0.2126 * srgbToLinear(rgb.r) + 0.7152 * srgbToLinear(rgb.g) + 0.0722 * srgbToLinear(rgb.b);
}

export function applyT3Palette(
  accentHex: string,
  appearance: "light" | "dark",
  tintMode: PanelTintMode = "neutral"
): (() => void) | undefined {
  const dark = appearance === "dark";
  if (tintMode === "neutral") return;

  const accentRgb = parseHexRgb(accentHex, { r: 80, g: 133, b: 251 });
  const accent = rgbToOklch(accentRgb);
  const hue = accent.C < 0.02 ? 250 : accent.h;

  // Exact T3 Code surface tint chroma & step formula (`themePalette.ts:895-940`)
  const tintC = Math.min(0.042, Math.max(0.008, accent.C * 0.22));
  const step = dark ? 1 : -1;

  const canvas: Oklch = dark
    ? { L: 0.165, C: tintC * 0.55, h: hue }
    : { L: 0.978, C: tintC * 0.45, h: hue };

  const surfaceAt = (deltaL: number, chroma = tintC): Oklch => ({
    L: Math.min(0.992, Math.max(0.05, canvas.L + step * deltaL)),
    C: chroma,
    h: hue,
  });

  const sidebar = surfaceAt(0.045, tintC * 1.4);
  const card = surfaceAt(dark ? 0.03 : 0.012, tintC * 0.85);
  const popover = surfaceAt(dark ? 0.075 : 0.004, tintC * 0.65);
  const border = surfaceAt(dark ? 0.16 : 0.12, Math.min(0.07, accent.C * 0.35));
  const input = surfaceAt(dark ? 0.21 : 0.16, Math.min(0.08, accent.C * 0.4));
  const secondary = surfaceAt(dark ? 0.1 : 0.06, Math.min(0.09, accent.C * 0.5));
  const muted = surfaceAt(dark ? 0.06 : 0.04, Math.min(0.06, accent.C * 0.35));
  const sidebarControl = surfaceAt(dark ? 0.1 : 0.07, tintC * 1.5);
  const sidebarRowHover = surfaceAt(dark ? 0.08 : 0.06, Math.min(0.08, accent.C * 0.45));
  const sidebarRowActive = surfaceAt(dark ? 0.12 : 0.09, Math.min(0.1, accent.C * 0.55));
  const sidebarRowSelected = surfaceAt(dark ? 0.14 : 0.1, Math.min(0.11, accent.C * 0.6));
  const sidebarBorder = surfaceAt(dark ? 0.17 : 0.12, Math.min(0.08, accent.C * 0.4));

  const foreground: Oklch = {
    L: dark ? 0.94 : 0.19,
    C: Math.min(0.03, accent.C * 0.22),
    h: hue,
  };
  const mutedForeground: Oklch = {
    L: dark ? 0.68 : 0.48,
    C: Math.min(0.024, accent.C * 0.18),
    h: hue,
  };
  const sidebarMutedForeground: Oklch = {
    L: dark ? 0.68 : 0.44,
    C: Math.min(0.028, accent.C * 0.22),
    h: hue,
  };

  const primary: Oklch = {
    L: dark ? Math.min(0.76, Math.max(0.58, accent.L)) : Math.min(0.52, Math.max(0.36, accent.L)),
    C: Math.min(0.22, Math.max(0.06, accent.C)),
    h: hue,
  };
  const primaryRgb = oklchToRgb(primary);
  const primaryFg = relativeLuminance(primaryRgb) > 0.36 ? "#141516" : "#ffffff";

  const root = document.documentElement.style;
  const overrides = {
    "--background": toCss(canvas),
    "--foreground": toCss(foreground),
    "--card": toCss(card),
    "--card-foreground": toCss(foreground),
    "--popover": toCss(popover),
    "--popover-foreground": toCss(foreground),
    "--primary": toHex(primaryRgb),
    "--primary-foreground": primaryFg,
    "--secondary": toCss(secondary),
    "--secondary-foreground": toCss(foreground),
    "--muted": toCss(muted),
    "--muted-foreground": toCss(mutedForeground),
    "--accent": toCss(sidebarRowSelected),
    "--accent-foreground": toCss(foreground),
    "--border": toCss(border),
    "--input": toCss(input),
    "--ring": toHex(primaryRgb),
    "--sidebar": toCss(sidebar),
    "--sidebar-foreground": toCss(foreground),
    "--sidebar-muted-foreground": toCss(sidebarMutedForeground),
    "--sidebar-control-surface": toCss(sidebarControl),
    "--sidebar-row-hover": toCss(sidebarRowHover),
    "--sidebar-row-active": toCss(sidebarRowActive),
    "--sidebar-row-selected": toCss(sidebarRowSelected),
    "--sidebar-border": toCss(sidebarBorder),
    "--surface-subtle": toCss(muted),
    "--surface-hover": toCss(sidebarRowHover),
    "--surface-active": toCss(sidebarRowSelected),
    "--switch-off": toCss(input),
  };
  for (const [name, value] of Object.entries(overrides)) root.setProperty(name, value);
  return () => {
    for (const name of Object.keys(overrides)) root.removeProperty(name);
  };
}
