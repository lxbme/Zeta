import { imageSize, type Bundle, type Portrait, type Scene } from "./model";
import { defaultPlacement, place, offset, visibleIn, type Layer } from "./placement";

export function editLayers(
  bundle: Bundle, scene: Scene, selected: Layer,
  commit: (next: Bundle, select?: Layer) => void,
) {
  const { doc, files } = bundle;
  const portraits = doc.portraits;
  const current = portraits.find(p => p.id === selected);
  const layers = [...portraits, { id: "bar" as const, z: 0 }].sort((a, b) => b.z - a.z);
  const index = layers.findIndex(l => l.id === selected);
  const full = portraits.length >= 8;

  function update(portrait: Portrait) {
    commit({ files, doc: { ...doc, portraits: portraits.map(p => p.id === portrait.id ? portrait : p) } });
  }

  // The list, including the row for the bar, is the sole source of paint order.
  // Keep only referenced assets. Copies share one PNG but own their placements.
  function save(rows: typeof layers, select: Layer, assets = files) {
    const bar = rows.findIndex(l => l.id === "bar");
    const portraits: Portrait[] = [];
    const used: Bundle["files"] = {};
    rows.forEach((layer, i) => {
      if (layer.id === "bar") return;
      portraits.push({ ...layer, z: bar - i });
      used[layer.asset] = assets[layer.asset];
    });
    commit({ files: used, doc: { ...doc, portraits } }, select);
  }

  function reorder(from: number, to: number) {
    if (from === to || to < 0 || to >= layers.length) return;
    const rows = layers.slice();
    const [moved] = rows.splice(from, 1);
    rows.splice(to, 0, moved);
    save(rows, moved.id);
  }

  function remove() {
    if (!current) return;
    const rows = layers.filter(layer => layer.id !== current.id);
    save(rows, rows[Math.min(index, rows.length - 1)].id);
  }

  function nextId() {
    let id = 1;
    while (portraits.some(layer => layer.id === id)) ++id;
    return id;
  }

  function copy() {
    if (!current || full) return;
    const rows = layers.slice();
    let duplicate = { ...current, id: nextId(), visible: true };
    const p = current.placements[scene];
    if (p) duplicate = place(duplicate, scene, { ...p, dx: offset(p.dx + 12), dy: offset(p.dy - 12) });
    rows.splice(index, 0, duplicate);
    save(rows, duplicate.id);
  }

  function insert(src: string, stem: string, replace: boolean) {
    const swap = replace && current;
    if (!swap && full) return;
    const existing = Object.keys(files).find(key => files[key] === src);
    let asset = existing ?? `assets/${stem}.png`;
    const keys = Object.keys(files).map(k => k.toLowerCase());
    for (let n = 2; !existing && keys.includes(asset.toLowerCase()); ++n) {
      asset = `assets/${stem}-${n}.png`;
    }
    const next = { ...files, [asset]: src };
    const used = new Set([asset, ...portraits.filter(l => l !== swap).map(l => l.asset)]);
    let pixels = 0;
    for (const key of used) {
      const { width, height } = imageSize(next[key]);
      pixels += width * height;
    }
    if (pixels > 4 * 1024 * 1024) throw new Error("图片解码后合计超过 16 MiB，请减小尺寸");
    if (swap) {
      save(layers.map(l => l === swap ? { ...swap, asset } : l), swap.id, next);
    } else {
      const id = nextId();
      const others = portraits.filter(p => visibleIn(p, scene));
      const anchor = (["top-right", "top-left", "top-center"] as const)
        .find(a => !others.some(p => p.placements[scene]?.anchor === a));
      const portrait: Portrait = {
        id, asset, z: 1, visible: true, scenes: [scene],
        placements: { [scene]: anchor ? { ...defaultPlacement, anchor } : { ...defaultPlacement, dy: -10 * others.length } },
      };
      save([portrait, ...layers], id, next);
    }
  }

  return { current, layers, index, full, update, reorder, remove, copy, insert };
}
