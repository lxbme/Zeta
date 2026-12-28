import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime } from "../api";
import type { ThemeConfig } from "../types";
import { fileData, type Bundle, type Preview } from "./model";

export interface Entry {
  id: string;
  rev: string;
  name: string;
}
export interface Catalog {
  entries: Entry[];
  active: Entry | null;
  current: ThemeConfig;
  warning: string | null;
}

export function newBundle(name: string, base: ThemeConfig, legacy = false): Bundle {
  return {
    doc: { version: 1, layout: legacy ? "legacy" : "v1", name, base, styles: {}, portraits: [] },
    files: {},
  };
}

export const themeStore = {
  async list(): Promise<Catalog> {
    return isTauriRuntime() ? invoke("theme_catalog") : (await import("./browser")).list();
  },
  async read(entry: Entry): Promise<Bundle> {
    return isTauriRuntime() ? invoke("theme_open", { entry }) : (await import("./browser")).read(entry);
  },
  async save(previous: Entry | null, value: Bundle): Promise<Entry> {
    const name = value.doc.name.trim();
    if (!name) throw new Error("请填写主题名称");
    const files = Object.fromEntries(value.doc.portraits.map(({ asset }) => [asset, value.files[asset]]));
    const bundle = { doc: { ...value.doc, name }, files };
    return isTauriRuntime()
      ? invoke("theme_save", { previous, bundle })
      : (await import("./browser")).save(previous, bundle);
  },
  async apply(entry: Entry): Promise<void> {
    if (isTauriRuntime()) return invoke("theme_apply", { entry });
    (await import("./browser")).apply(entry);
  },
  async remove(entry: Entry): Promise<void> {
    if (isTauriRuntime()) return invoke("theme_delete", { entry });
    (await import("./browser")).remove(entry);
  },
  async importFile(file: File): Promise<Bundle> {
    if (!isTauriRuntime()) return (await import("./browser")).unpack(file);
    const bundle = await invoke<Bundle>("theme_import", { data: await fileData(file) });
    if (file.name.toLowerCase().endsWith(".toml")) {
      bundle.doc.name = file.name.slice(0, -5).trim() || "导入的主题";
    }
    return bundle;
  },
  async exportFile(bundle: Bundle, baseOnly = false): Promise<boolean> {
    if (isTauriRuntime()) return invoke("theme_export", { bundle, baseOnly });
    return (await import("./browser")).pack(bundle, baseOnly);
  },
  thumbnail(entry: Entry): Promise<Preview | null> {
    if (!isTauriRuntime()) return Promise.resolve(null);
    return invoke<Preview>("theme_thumbnail", { entry, scale: window.devicePixelRatio });
  },
};
