import type { Anchor, Placement, Portrait, Scene } from "./model";

export const sceneNames = {
  bar: "横排候选", grid: "九宫格", stream: "流式提示", semantic: "语境建议", voice: "语音输入",
};
export const scenes = Object.keys(sceneNames) as Scene[];

export type Layer = number | "bar";
export type Size = { width: number; height: number };
export type Point = { x: number; y: number };
export type Rect = Size & Point;
export type Corner = "nw" | "ne" | "sw" | "se";
export const defaultPlacement: Placement = { anchor: "top-right", dx: 0, dy: 0, width: 96, opacity: 1 };

export function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

export function visibleIn(p: Portrait, scene: Scene) {
  return p.visible && p.scenes.includes(scene);
}

export function place(p: Portrait, scene: Scene, next: Placement): Portrait {
  return { ...p, placements: { ...p.placements, [scene]: next } };
}

export function toggleScene(p: Portrait, current: Scene, scene: Scene): Portrait {
  // Membership and remembered positions have separate lifetimes.
  if (p.scenes.includes(scene)) {
    return { ...p, scenes: p.scenes.filter(s => s !== scene) };
  }
  const seed = p.placements[scene] ?? p.placements[current] ?? defaultPlacement;
  return place({ ...p, scenes: [...p.scenes, scene] }, scene, { ...seed });
}

const horizontal = ["left", "center", "right"] as const;
const vertical = ["top", "bottom"] as const;

// The panel's real top left is the origin. Shadows and the grid's page dots are outside it.
export function bounds(panel: Size, ratio: number, p: Placement): Rect {
  const width = Math.min(p.width, 192 / ratio);
  const height = width * ratio;
  const factor = p.anchor.endsWith("left") ? 0 : p.anchor.endsWith("right") ? 1 : 0.5;
  return {
    width, height, x: (panel.width - width) * factor + p.dx,
    y: (p.anchor.startsWith("top") ? -height : panel.height) + p.dy,
  };
}

export function overlaps(panel: Size, r: Rect) {
  return r.x < panel.width && r.x + r.width > 0 && r.y < panel.height && r.y + r.height > 0;
}

export function offset(value: number) {
  return clamp(Math.round(value), -350, 350);
}

export function move(panel: Size, r: Rect, origin: Placement, delta: Point, snap: number) {
  const x = r.x + delta.x;
  const y = r.y + delta.y;
  const lefts = [0, (panel.width - r.width) / 2, panel.width - r.width];
  const col = lefts.reduce((nearest, left, i) =>
    Math.abs(left - x) < Math.abs(lefts[nearest] - x) ? i : nearest,
    horizontal.findIndex(side => origin.anchor.endsWith(side)));
  const row = y + r.height / 2 <= panel.height / 2 ? 0 : 1;
  const baseY = row === 0 ? -r.height : panel.height;
  const anchor: Anchor = `${vertical[row]}-${horizontal[col]}`;
  const dx = x - lefts[col], dy = y - baseY;
  const snapX = Math.abs(dx) < snap, snapY = Math.abs(dy) < snap;
  return {
    placement: { ...origin, anchor, dx: snapX ? 0 : offset(dx), dy: snapY ? 0 : offset(dy) },
    guideX: snapX ? panel.width * col / 2 : undefined,
    guideY: snapY ? panel.height * row : undefined,
  };
}

export function resize(panel: Size, r: Rect, origin: Placement, delta: Point, corner: Corner): Placement {
  const sx = corner.endsWith("e") ? 1 : -1;
  const sy = corner.startsWith("s") ? 1 : -1;
  const ratio = r.height / r.width;
  const change = (sx * delta.x + ratio * sy * delta.y) / (1 + ratio * ratio);
  const width = clamp(Math.round(r.width + change), 24, Math.min(192, Math.ceil(192 / ratio)));
  const next = { ...origin, width };
  const resized = bounds(panel, ratio, next);
  // Keep the opposite corner fixed even for center and bottom anchors.
  next.dx = offset(origin.dx + r.x - resized.x + (sx < 0 ? r.width - resized.width : 0));
  next.dy = offset(origin.dy + r.y - resized.y + (sy < 0 ? r.height - resized.height : 0));
  return next;
}
