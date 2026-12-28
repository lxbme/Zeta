import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { strToU8, zipSync } from "fflate";
import { THEME_PRESETS } from "../src/api";
import { unpack } from "../src/theme/browser";
import { newBundle } from "../src/theme/library";

const doc = newBundle("测试配置", THEME_PRESETS["macos-light"]).doc;
const png = readFileSync("../../brand/launcher/desktop/dark/zeta-32.png");
const asset = "assets/img.png";
const place = { anchor: "top-center", dx: 32, dy: 39, width: 97, opacity: 1 };
const layer = { id: 1, asset, z: 1, visible: true, scenes: ["semantic"], placements: { semantic: place } };

function archive(manifest: unknown, files: Record<string, Uint8Array> = {}) {
  const bytes = zipSync({ "theme.json": strToU8(JSON.stringify(manifest)), ...files });
  return new File([new Uint8Array(bytes)], "test.zeta-theme");
}

test("browser imports validate all stored placements, scene styles and referenced files", async () => {
  await expect(unpack(archive(doc))).resolves.toEqual({ doc, files: {} });
  for (const invalid of [
    { base: { ...doc.base, font_size: 65 } },
    { styles: { grid: { tab_picker_layout: "grid" } } },
    { styles: { voice: { accent_color: "#wrong" } } },
    { styles: { other: {} } },
    { portraits: [{ ...layer, z: 0 }] },
    { portraits: [layer, { ...layer, z: -1 }] },
    { portraits: [{ ...layer, placements: { ...layer.placements, bar: { ...place, dy: 351 } } }] },
    { portraits: [{ ...layer, placements: { semantic: { ...place, opacity: -1 } } }] },
    { portraits: [{ ...layer, scenes: ["bar"] }] },
  ]) {
    await expect(unpack(archive({ ...doc, ...invalid }, { [asset]: png }))).rejects.toThrow(/图层|立绘|样式|字段/);
  }
  await expect(unpack(archive(doc, { [asset]: png }))).rejects.toThrow();
  await expect(unpack(archive({ ...doc, portraits: [layer] }, { [asset]: png.subarray(0, 40) }))).rejects.toThrow(/PNG/);
});

test("legacy imports keep safe old values and ignore the external revision", async () => {
  const legacy = (text: string) => unpack(new File([text], "old.toml"));
  const value = await legacy('font_size = 20\nhint_timeout_ms = 0\n[zeta_theme]\nid = "local"');
  expect(value.doc.base.font_size).toBe(20);
  expect(value.doc.base.hint_timeout_ms).toBe(0);
  expect(value.doc.layout).toBe("legacy");
  await expect(legacy('padding_x = -1')).rejects.toThrow();
  await expect(legacy('text_color = "red"')).rejects.toThrow();
});

test("a fake or damaged portrait cannot change the draft or make the picker unusable", async ({ page }) => {
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
  await page.goto("http://zeta.test/");
  await page.getByRole("button", { name: "胶囊外观", exact: true }).click();
  await page.getByRole("button", { name: "新建主题" }).click();
  await page.getByRole("button", { name: "添加立绘" }).click();
  const input = page.getByLabel("选择本地图片");
  for (const data of [Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>'), png.subarray(0, -12)]) {
    await input.setInputFiles({ name: "img.png", mimeType: "image/png", buffer: data });
    await expect(page.getByRole("alert")).toContainText("PNG");
    await expect(page.locator("[data-portrait]")).toHaveCount(0);
  }
  await input.setInputFiles({ name: "con.png", mimeType: "image/png", buffer: png });
  await expect(page.locator("[data-portrait]")).toHaveCount(1);
  await expect(page.locator('[data-layer="1"]')).not.toContainText("con.png");

  // The initial click on the track may fire before the control gains focus.
  const width = page.getByLabel("宽度", { exact: true });
  const track = (await page.getByLabel("宽度滑块").boundingBox())!;
  await page.mouse.move(track.x + track.width / 2, track.y + track.height / 2);
  await page.mouse.down();
  await page.mouse.move(track.x + track.width * .85, track.y + track.height / 2, { steps: 10 });
  await page.mouse.up();
  await expect(width).not.toHaveValue("96");
  await page.getByRole("button", { name: "撤销", exact: true }).click();
  await expect(width).toHaveValue("96");
});
