import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../api";
import type { ThemeConfig } from "../types";

export const presetNames: Record<string, string> = {
  "macos-light": "macOS 浅色",
  "macos-dark": "macOS 深色",
  "catppuccin-mocha": "Catppuccin Mocha",
  "catppuccin-latte": "Catppuccin Latte",
  "tokyo-night": "Tokyo Night",
  "minimal-light": "极简浅白",
};

export type Scene = "bar" | "grid" | "stream" | "semantic" | "voice";
export type Anchor = `${"top" | "bottom"}-${"left" | "center" | "right"}`;
export interface Placement {
  anchor: Anchor;
  dx: number;
  dy: number;
  width: number;
  opacity: number;
}

export interface Portrait {
  id: number;
  asset: string;
  z: number;
  visible: boolean;
  scenes: Scene[];
  placements: Partial<Record<Scene, Placement>>;
}

export interface ThemeDocument {
  version: 1;
  name: string;
  layout: "legacy" | "v1";
  base: ThemeConfig;
  styles: Partial<Record<Scene, Partial<ThemeConfig>>>;
  portraits: Portrait[];
}

export interface Bundle {
  doc: ThemeDocument;
  files: Record<string, string>;
}

export interface Preview {
  src: string;
  width: number;
  height: number;
  panel: [number, number, number, number];
}

export function resolveStyle(doc: ThemeDocument, scene: Scene): ThemeConfig {
  return { ...doc.base, ...doc.styles[scene], tab_picker_layout: doc.base.tab_picker_layout };
}

export function previewBar(
  theme: ThemeConfig, layout: ThemeDocument["layout"], scene: Scene, long: boolean, scale: number,
): Promise<Preview | null> {
  if (!isTauriRuntime()) return Promise.resolve(null);
  return invoke<Preview>("theme_preview", { theme, layout, scene, long, scale });
}

export function imageSize(src: string) {
  // These are canonical PNGs. Read only the header, never decode an entire image during drag.
  const data = atob(src.slice(src.indexOf(",") + 1, src.indexOf(",") + 33));
  const header = new DataView(Uint8Array.from(data, c => c.charCodeAt(0)).buffer);
  return { width: header.getUint32(16), height: header.getUint32(20) };
}

export function fileData(file: Blob): Promise<string> {
  if (file.size > 16 * 1024 * 1024) return Promise.reject(new Error("文件超过 16 MiB"));
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error("无法读取文件"));
    reader.onload = () => resolve(String(reader.result));
    reader.readAsDataURL(file);
  });
}

export async function normalizeImage(file: File): Promise<string> {
  if (isTauriRuntime()) return invoke<string>("theme_image", { data: await fileData(file) });
  if (file.size > 16 * 1024 * 1024) throw new Error("文件超过 16 MiB");
  const { browserImage } = await import("./browserImage");
  return browserImage(new Uint8Array(await file.arrayBuffer()));
}

export function portableName(stem: string) {
  return /^[\w-]{1,128}$/.test(stem) && !/^(CON|PRN|AUX|NUL|COM\d|LPT\d)$/i.test(stem);
}
