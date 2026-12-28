// Standalone browser preview only. Inspect dimensions and animation markers
// before handing data to a decoder. Never trust the extension or MIME label.
import { fileData } from "./model";

function size(type: string, width: number, height: number) {
  if (!width || !height || Math.max(width, height) > 2048) {
    throw new Error("图片尺寸须在 1 × 1 到 2048 × 2048 之间");
  }
  return { type, width, height };
}

function png(view: DataView) {
  if (view.byteLength < 45 || view.getUint32(0) !== 0x89504e47 || view.getUint32(4) !== 0x0d0a1a0a ||
      view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452) throw new Error("PNG 文件头无效");
  let hasData = false;
  for (let at = 8; at + 12 <= view.byteLength;) {
    const length = view.getUint32(at);
    const chunk = view.getUint32(at + 4);
    at += 12 + length;
    if (chunk === 0x6163544c) throw new Error("不支持动态 PNG"); // acTL
    if (chunk === 0x49444154) hasData = true; // IDAT
    if (chunk === 0x49454e44) { // IEND
      if (hasData && length === 0 && at === view.byteLength && view.getUint32(at - 4) === 0xae426082) {
        return size("image/png", view.getUint32(16), view.getUint32(20));
      }
      break;
    }
  }
  throw new Error("PNG 文件不完整");
}

function jpeg(view: DataView) {
  for (let at = 2; at + 9 <= view.byteLength && view.getUint8(at) === 0xff;) {
    const marker = view.getUint8(++at);
    if (marker === 0xff) continue;
    const length = view.getUint16(++at);
    if (length < 2 || at + length > view.byteLength || marker === 0xda) break;
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
      return size("image/jpeg", view.getUint16(at + 5), view.getUint16(at + 3));
    }
    at += length;
  }
  throw new Error("JPG 文件头无效");
}

function webp(view: DataView) {
  const u32 = (offset: number) => view.getUint32(offset, true);
  if (view.byteLength >= 30 && view.getUint32(8) === 0x57454250 && u32(4) === view.byteLength - 8) {
    for (let at = 12; at + 8 <= view.byteLength;) {
      const chunk = view.getUint32(at);
      const len = u32(at + 4);
      at += 8;
      if (at + len > view.byteLength) break;
      if (chunk === 0x414e494d || chunk === 0x414e4d46) throw new Error("不支持动态 WebP");
      if (chunk === 0x56503858 && len >= 10) { // VP8X
        if (view.getUint8(at) & 2) throw new Error("不支持动态 WebP");
        size("image/webp", (u32(at + 4) & 0xffffff) + 1, (u32(at + 6) >>> 8) + 1);
      }
      if (chunk === 0x56503820 && len >= 10) { // VP8
        return size("image/webp", view.getUint16(at + 6, true) & 0x3fff, view.getUint16(at + 8, true) & 0x3fff);
      }
      if (chunk === 0x5650384c && len >= 5) { // VP8L
        const dims = u32(at + 1);
        return size("image/webp", (dims & 0x3fff) + 1, ((dims >>> 14) & 0x3fff) + 1);
      }
      at += len + (len & 1);
    }
  }
  throw new Error("WebP 文件头无效");
}

export async function browserImage(bytes: Uint8Array, pngBudget?: { remaining: number }): Promise<string> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (bytes.length < 4) throw new Error("请选择静态 PNG、JPG 或 WebP 图片");
  const info = pngBudget || view.getUint32(0) === 0x89504e47 ? png(view)
    : view.getUint16(0) === 0xffd8 ? jpeg(view)
    : view.getUint32(0) === 0x52494646 ? webp(view) : null;
  if (!info) throw new Error("请选择静态 PNG、JPG 或 WebP 图片");
  if (pngBudget) {
    pngBudget.remaining -= 4 * info.width * info.height;
    if (pngBudget.remaining < 0) throw new Error("图片解码后合计超过 16 MiB");
  }

  const blob = new Blob([new Uint8Array(bytes)], { type: info.type });
  const bitmap = await createImageBitmap(blob).catch(() => {
    throw new Error("图片解码失败，请选择有效的静态 PNG、JPG 或 WebP");
  });
  try {
    size(info.type, bitmap.width, bitmap.height);
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    canvas.getContext("2d")!.drawImage(bitmap, 0, 0);
    const normalized = await new Promise<Blob>((resolve, reject) => canvas.toBlob(
      result => result ? resolve(result) : reject(new Error("无法转换为 PNG")),
      "image/png",
    ));
    return fileData(normalized);
  } finally {
    bitmap.close();
  }
}
