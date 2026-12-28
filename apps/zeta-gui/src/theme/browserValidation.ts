import { THEME_PRESETS } from "../api";
import type { ThemeConfig } from "../types";
import { portableName, type ThemeDocument } from "./model";
import { scenes } from "./placement";

const defaults = THEME_PRESETS["macos-light"];
const fields = Object.keys(defaults) as (keyof ThemeConfig)[];
const integer = (n: number, min: number, max: number) => Number.isInteger(n) && n >= min && n <= max;

function shape(obj: object, keys: string[], partial = false) {
  if (!obj || typeof obj !== "object" || Array.isArray(obj)) throw new Error("无效的主题配置");
  for (const key of Object.keys(obj)) {
    if (!keys.includes(key)) throw new Error("未知的主题字段 " + key);
  }
  if (!partial) {
    for (const key of keys) {
      if (!Object.hasOwn(obj, key)) throw new Error("缺少主题字段 " + key);
    }
  }
}

function validateStyle(style: Partial<ThemeConfig>, partial = false) {
  shape(style, fields, partial);
  for (const key of fields) {
    if (partial && !Object.hasOwn(style, key)) continue;
    const value = style[key];
    const fail = () => { throw new Error("无效的样式字段 " + key); };
    if (typeof value !== typeof defaults[key]) fail();
    if (key === "tab_picker_layout") {
      if (partial || (value !== "grid" && value !== "bar")) fail();
    } else if (key === "font_family") {
      if (/\p{Cc}/u.test(String(value))) fail();
    } else if (typeof value === "string" && key !== "preset") {
      if (!/^#?[\da-f]{6}([\da-f]{2})?$/i.test(value.trim())) fail();
    } else if (typeof value === "number") {
      if (!Number.isFinite(value) || value < 0) fail();
      if (key === "font_size" || key === "badge_font_size") {
        if (!value || value > 64) fail();
      } else if (key === "hint_timeout_ms" || key === "semantic_hint_timeout_ms") {
        if (!integer(value, 0, 86_400_000)) fail();
      } else if (value > (key === "border_width" ? 16 : 128)) fail();
    }
  }
}

export function validAsset(path: string) {
  return typeof path === "string" && path.startsWith("assets/") && path.endsWith(".png") &&
    portableName(path.slice(7, -4));
}

export function validateTheme(doc: ThemeDocument) {
  shape(doc, ["version", "name", "layout", "base", "styles", "portraits"]);
  if (doc.version !== 1 || !["v1", "legacy"].includes(doc.layout) ||
      typeof doc.name !== "string" || !doc.name.trim() || /\p{Cc}/u.test(doc.name)) {
    throw new Error("不支持的主题名称、版本或排版");
  }
  validateStyle(doc.base);
  shape(doc.styles, scenes, true);
  for (const style of Object.values(doc.styles)) validateStyle(style, true);
  if (!Array.isArray(doc.portraits) || doc.portraits.length > 8) throw new Error("最多添加 8 张立绘");
  const ids = new Set<number>(), order = new Set<number>(), assets = new Set<string>();
  for (const p of doc.portraits) {
    shape(p, ["id", "asset", "visible", "z", "scenes", "placements"]);
    if (!integer(p.id, 0, 4294967295) || ids.has(p.id) || typeof p.visible !== "boolean" ||
        !integer(p.z, -2147483648, 2147483647) || p.z === 0 || order.has(p.z) || !validAsset(p.asset)) {
      throw new Error("无效的图层或图片名");
    }
    ids.add(p.id);
    order.add(p.z);
    assets.add(p.asset);
    shape(p.placements, scenes, true);
    if (!Array.isArray(p.scenes) || new Set(p.scenes).size !== p.scenes.length ||
        p.scenes.some(s => !scenes.includes(s) || !Object.hasOwn(p.placements, s))) {
      throw new Error("立绘的场景重复或缺少位置");
    }
    for (const pos of Object.values(p.placements)) {
      shape(pos, ["anchor", "dx", "dy", "width", "opacity"]);
      if (typeof pos.anchor !== "string" || !/^(top|bottom)-(left|center|right)$/.test(pos.anchor) ||
          !integer(pos.dx, -350, 350) || !integer(pos.dy, -350, 350) || !integer(pos.width, 24, 192) ||
          !Number.isFinite(pos.opacity) || pos.opacity < 0 || pos.opacity > 1) {
        throw new Error("立绘位置、尺寸或不透明度无效");
      }
    }
  }
  return assets;
}
