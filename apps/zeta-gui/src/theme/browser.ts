// Same user flows in the standalone Vite preview. Production uses the native
// library, which performs its own validation and never consumes this storage.
import { strToU8, unzipSync, zipSync } from "fflate";
import { parse, stringify } from "smol-toml";
import { THEME_PRESETS } from "../api";
import { newBundle, type Catalog, type Entry } from "./library";
import type { Bundle, ThemeDocument } from "./model";
import { browserImage } from "./browserImage";
import { validAsset, validateTheme } from "./browserValidation";

const key = "zeta.theme.library.v1";
type Saved = { entry: Entry; bundle: Bundle };
interface Store { saved: Saved[]; active: Saved | null }

function store(): Store {
  return JSON.parse(localStorage.getItem(key) || '{"saved":[],"active":null}');
}
function write(state: Store) {
  localStorage.setItem(key, JSON.stringify(state));
}
function find(state: Store, ref: Entry): Saved {
  const row = [...state.saved, state.active].find(
    x => x?.entry.id === ref.id && x.entry.rev === ref.rev,
  );
  if (!row) throw new Error("主题已更新，请重新打开");
  return row;
}
export function list(): Catalog {
  const { saved, active } = store();
  return { entries: saved.map(x => x.entry), active: active?.entry ?? null, warning: null,
    current: active?.bundle.doc.base ?? THEME_PRESETS["macos-light"] };
}
export function read(entry: Entry) {
  return find(store(), entry).bundle;
}
export function save(previous: Entry | null, bundle: Bundle) {
  validateTheme(bundle.doc);
  const state = store();
  if (previous && !state.saved.some(x => x.entry.id === previous.id && x.entry.rev === previous.rev)) {
    throw new Error("主题已更新，请重新打开");
  }
  state.saved = state.saved.filter(x => x.entry.id !== previous?.id);
  let name = bundle.doc.name;
  for (let n = 2; state.saved.some(x => x.entry.name === name); ++n) name = bundle.doc.name + " " + n;
  const token = () => Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16)).join("");
  const entry = { id: previous?.id ?? token(), rev: token(), name };
  state.saved.unshift({ entry, bundle: { ...bundle, doc: { ...bundle.doc, name } } });
  write(state);
  return entry;
}
export function apply(entry: Entry) {
  const state = store();
  state.active = find(state, entry);
  write(state);
}
export function remove(entry: Entry) {
  const state = store();
  if (state.active?.entry.id === entry.id) throw new Error("请先应用另一个主题");
  state.saved = state.saved.filter(x => x.entry.id !== entry.id || x.entry.rev !== entry.rev);
  write(state);
}

export async function unpack(file: File): Promise<Bundle> {
  if (file.size > 16 * 1024 * 1024) throw new Error("文件超过 16 MiB");
  const bytes = new Uint8Array(await file.arrayBuffer());
  const utf8 = new TextDecoder("utf-8", { fatal: true });
  if (bytes.length < 4 || new DataView(bytes.buffer).getUint32(0) !== 0x504b0304) {
    if (file.size > 128 * 1024) throw new Error("旧版主题不可超过 128 KiB");
    const data = parse(utf8.decode(bytes));
    const key = String(data.preset ?? "macos-light").toLowerCase();
    const id = key === "minimal-light" || key === "light" ? "catppuccin-latte" :
      key === "macos" ? "macos-light" : Object.hasOwn(THEME_PRESETS, key) ? key : "catppuccin-mocha";
    const base = THEME_PRESETS[id];
    const entries = Object.entries(data).filter(([k]) => Object.hasOwn(base, k));
    if (!entries.length) throw new Error("无法识别 Zeta 主题配置");
    const name = file.name.replace(/\.toml$/i, "").trim() || "导入的主题";
    const bundle = newBundle(name, { ...base, ...Object.fromEntries(entries) }, true);
    validateTheme(bundle.doc);
    return bundle;
  }
  let size = 0;
  const seen = new Set<string>();
  const zip = unzipSync(bytes, {
    filter: f => {
      size += f.originalSize;
      const type = f.attrs >>> 28;
      if ((type !== 0 && type !== 8) || (f.attrs & 0x10) ||
          (f.compression === 0 && f.size !== f.originalSize) ||
          seen.has(f.name.toLowerCase()) || seen.size >= 9 || size > 24 * 1024 * 1024 ||
          !(f.name === "theme.json" ? f.originalSize <= 128 * 1024 : validAsset(f.name))) {
        throw new Error("压缩包内容无效");
      }
      seen.add(f.name.toLowerCase());
      return true;
    }
  });
  if (!zip["theme.json"]) throw new Error("主题包缺少配置");
  const doc: ThemeDocument = JSON.parse(utf8.decode(zip["theme.json"]));
  const assets = validateTheme(doc);
  if (seen.size !== assets.size + 1) throw new Error("主题包缺图或包含多余文件");
  const files: Bundle["files"] = {};
  const budget = { remaining: 16 * 1024 * 1024 };
  for (const asset of assets) {
    if (!zip[asset]) throw new Error("主题缺少图片 " + asset);
    try {
      files[asset] = await browserImage(zip[asset], budget);
    } catch (error) {
      throw new Error(`${asset} · ${error instanceof Error ? error.message : error}`);
    }
  }
  return { doc, files };
}
export function pack({doc,files}: Bundle, baseOnly = false) {
  const assets = validateTheme(doc);
  if (baseOnly) {
    const text = stringify(doc.base);
    if (strToU8(text).length > 128 * 1024) throw new Error("旧版主题不可超过 128 KiB");
    return download(doc.name + ".toml", new Blob([text], { type: "application/toml" }));
  }
  const manifest = strToU8(JSON.stringify(doc));
  if (manifest.length > 128 * 1024) throw new Error("主题清单超过 128 KiB");
  const parts: Record<string, Uint8Array> = { "theme.json": manifest };
  for (const name of assets) {
    const url = files[name];
    if (!url) throw new Error("主题缺少图片 " + name);
    parts[name] = Uint8Array.from(atob(url.split(",")[1]), c => c.charCodeAt(0));
  }
  const packed = zipSync(parts, { level: 6 });
  if (packed.length > 16 * 1024 * 1024) throw new Error("主题包超过 16 MiB");
  return download(doc.name + ".zeta-theme", new Blob([new Uint8Array(packed)]));
}

function download(name: string, blob: Blob) {
  const anchor = document.createElement("a");
  anchor.href = URL.createObjectURL(blob);
  anchor.download = name;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(anchor.href), 2000);
  return true;
}
