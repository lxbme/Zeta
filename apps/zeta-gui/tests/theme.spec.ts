import { test, expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { strFromU8, unzipSync } from "fflate";

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });

async function addPortrait(page: Page) {
  const chooser = page.waitForEvent("filechooser");
  await button(page, "添加立绘").click();
  await (await chooser).setFiles("../../brand/launcher/desktop/dark/zeta-32.png");
  await expect(page.locator("[data-portrait]").first()).toBeVisible();
}

async function selectScene(page: Page, name: string) {
  await page.getByRole("combobox", { name: "预览场景" }).click();
  await page.getByRole("option", { name, exact: true }).click();
}

async function library(page: Page) {
  await page.goto("http://zeta.test/");
  await page.getByRole("button", { name: "胶囊外观", exact: true }).click();
  await expect(button(page, "新建主题")).toBeVisible();
}

test.beforeEach(async ({ page }) => {
  await page.route("http://zeta.test/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
  await page.setViewportSize({ width: 1060, height: 720 });
  await library(page);
});

test("light and dark dot grids only affect the canvas", async ({ page }) => {
  await expect(page.locator(".tl-hero")).toHaveCSS("background-size", "16px 16px");
  await expect(page.locator(".tl-cover").first()).toHaveCSS("background-size", "16px 16px");
  await button(page, "新建主题").click();
  await button(page, "保存").click();
  await expect(button(page, "保存")).toBeDisabled();
  const grid = page.locator(".te-canvas");
  const background = () => grid.evaluate(el => getComputedStyle(el).backgroundColor);
  const original = await background();
  const bar = page.getByTestId("theme-bar");
  await expect(bar).toBeVisible();
  const frame = await bar.boundingBox();
  for (let i = 0; i < 2; ++i) {
    await expect(grid).toHaveCSS("background-image", /radial-gradient/);
    await expect(grid).toHaveCSS("background-size", "16px 16px");
    await button(page, "切换预览背景").click();
    if (i === 0) expect(await background()).not.toEqual(original);
    expect(await bar.boundingBox()).toEqual(frame);
    await expect(button(page, "保存")).toBeDisabled();
  }
  expect(await background()).toEqual(original);
});

test("a shared portrait has independent placements and true stacking after reopening", async ({ page }) => {
  await button(page, "新建主题").click();
  await page.getByLabel("主题名称").fill("午后的月亮");
  await addPortrait(page);
  const horizontal = page.getByLabel("横向偏移", { exact: true });
  const vertical = page.getByLabel("纵向偏移", { exact: true });
  const membership = page.getByRole("group", { name: "显示场景" });
  await horizontal.fill("-26");
  await vertical.fill("3");
  await membership.getByRole("button", { name: /语境/ }).click();
  await selectScene(page, "语境建议");
  await button(page, "居中").click();
  await horizontal.fill("32");
  await vertical.fill("39");
  await page.getByLabel("宽度", { exact: true }).fill("97");
  await expect(page.locator("[data-portrait]").first()).toBeVisible();
  const onTop = () =>
    page.evaluate(() => {
      const art = document.querySelector("[data-portrait]")!;
      const bar = document.querySelector("[data-testid=theme-bar]")!;
      const a = art.getBoundingClientRect(),
        b = bar.getBoundingClientRect();
      const x = (Math.max(a.left, b.left) + Math.min(a.right, b.right)) / 2;
      const y = (Math.max(a.top, b.top) + Math.min(a.bottom, b.bottom)) / 2;
      const order = document.elementsFromPoint(x, y);
      return order.indexOf(art) >= 0 && order.indexOf(art) < order.indexOf(bar);
    });
  await expect.poll(onTop).toBe(true);
  await button(page, "下移一层").click();
  await expect.poll(onTop).toBe(false);
  await button(page, "上移一层").click();
  await expect.poll(onTop).toBe(true);
  await selectScene(page, "横排候选");
  await expect(horizontal).toHaveValue("-26");
  await expect(vertical).toHaveValue("3");
  await membership.getByRole("button", { name: /语境/ }).click();
  await membership.getByRole("button", { name: /语境/ }).click();
  await selectScene(page, "语境建议");
  await expect(vertical).toHaveValue("39");
  await button(page, "应用").click();
  await expect(button(page, "保存")).toBeDisabled();
  await library(page);
  await button(page, "编辑 午后的月亮").click();
  await page.locator('[data-layer="1"]').click();
  await expect(horizontal).toHaveValue("-26");
  await selectScene(page, "语境建议");
  await expect(horizontal).toHaveValue("32");
  await expect(vertical).toHaveValue("39");
});

test("replacing a local image preserves the layer and the placement in each scene", async ({ page }) => {
  await button(page, "新建主题").click();
  await expect(page.locator("[data-portrait]")).toHaveCount(0);
  await addPortrait(page);
  const x = page.getByLabel("横向偏移", { exact: true });
  await x.fill("10");
  await button(page, "九宫格").click();
  await selectScene(page, "九宫格");
  await x.fill("-7");
  const chooser = page.waitForEvent("filechooser");
  await button(page, "更换图片").click();
  await (await chooser).setFiles("../../brand/launcher/desktop/dark/zeta-64.png");
  await expect(page.locator('[data-layer="1"]')).toContainText("zeta-64.png");
  await expect(page.locator("[data-portrait]")).toHaveCount(1);
  await expect(x).toHaveValue("-7");
  await selectScene(page, "横排候选");
  await expect(x).toHaveValue("10");
  await expect(page.locator("[data-portrait]")).toHaveCount(1);
});

test("drag and undo are scoped to the displayed scene, including a package round trip", async ({ page }) => {
  await button(page, "新建主题").click();
  const name = page.getByLabel("主题名称");
  const x = page.getByLabel("横向偏移", { exact: true });
  const y = page.getByLabel("纵向偏移", { exact: true });
  await name.fill("星河");
  await button(page, "配色").click();
  const preset = page.getByLabel("配色预设", { exact: true });
  await selectScene(page, "九宫格");
  await preset.selectOption("tokyo-night");
  await selectScene(page, "横排候选");
  await expect(preset).toHaveValue("macos-light");
  await addPortrait(page);
  await button(page, "九宫格").click();
  await selectScene(page, "九宫格");
  const art = page.locator("[data-portrait]").first();
  const rect = (await art.boundingBox())!;
  const cx = rect.x + rect.width / 2,
    cy = rect.y + rect.height / 2;
  await page.mouse.move(cx, cy);
  await page.mouse.down();
  await page.mouse.move(cx + 14, cy - 26, { steps: 7 });
  await page.mouse.up();
  await expect(x).toHaveValue("14");
  await expect(y).toHaveValue("-26");
  await button(page, "撤销").click();
  await expect(y).toHaveValue("0");
  await button(page, "重做").click();
  await expect(y).toHaveValue("-26");
  await selectScene(page, "横排候选");
  await expect(x).toHaveValue("0");
  await expect(y).toHaveValue("0");
  await button(page, "应用").click();
  await expect(page.getByText("未保存", { exact: true })).toHaveCount(0);
  await button(page, "返回主题库").click();
  const downloaded = page.waitForEvent("download");
  await expect(button(page, "导出").locator("svg.lucide-share")).toBeVisible();
  await button(page, "导出").click();
  const archive = await downloaded;
  expect(archive.suggestedFilename()).toBe("星河.zeta-theme");
  const entries = unzipSync(readFileSync(await archive.path()), {
    filter(entry) {
      expect(entry.compression).toBe(8);
      return true;
    },
  });
  expect(Object.keys(entries).sort()).toEqual(["assets/zeta-32.png", "theme.json"]);
  expect(strFromU8(entries["theme.json"])).not.toContain("base64");
  expect(Array.from(entries["assets/zeta-32.png"].slice(0, 4))).toEqual([137, 80, 78, 71]);
  await page.getByLabel("选择主题文件").setInputFiles(await archive.path());
  await expect(name).toHaveValue("星河");
  await selectScene(page, "九宫格");
  await button(page, "配色").click();
  await expect(preset).toHaveValue("tokyo-night");
  await page.locator('[data-layer="1"] .te-layer-name').click();
  await expect(x).toHaveValue("14");
  await expect(y).toHaveValue("-26");
  await selectScene(page, "横排候选");
  await expect(y).toHaveValue("0");
  await button(page, "返回主题库").click();
  await button(page, "保存并离开").click();
  await expect(button(page, "编辑 星河 2")).toBeVisible();
  await expect(page.locator(".tl-details h3")).toHaveText("星河");
});

test("editing the current theme reopens the latest saved changes without applying them", async ({ page }) => {
  await button(page, "新建主题").click();
  const name = page.getByLabel("主题名称");
  await name.fill("原名");
  await button(page, "应用").click();
  await expect(page.getByText("未保存", { exact: true })).toHaveCount(0);
  await name.fill("新名字");
  await button(page, "保存").click();
  await button(page, "返回主题库").click();
  await expect(page.locator(".tl-details h3")).toHaveText("原名");
  await expect(page.getByText("有未应用更改")).toBeVisible();
  await button(page, "编辑").click();
  await expect(name).toHaveValue("新名字");
  await name.fill("新名字 2");
  await button(page, "应用").click();
  await button(page, "返回主题库").click();
  await expect(page.locator(".tl-details h3")).toHaveText("新名字 2");
  await expect(page.getByText("有未应用更改")).toHaveCount(0);
});

test("switching back to an existing palette doesn't grow the library", async ({ page }) => {
  const apply = async (name: string) => {
    await button(page, "应用 " + name)
      .last()
      .click();
    await expect(page.locator(".tl-details h3")).toHaveText(name);
  };
  await apply("Tokyo Night");
  await apply("极简浅白");
  const count = await page.locator(".tl-card").count();
  await apply("Tokyo Night");
  await expect(page.locator(".tl-card")).toHaveCount(count);
});

test("the legacy export carries only the base style and can be imported again", async ({ page }) => {
  await button(page, "新建主题").click();
  await page.getByLabel("主题名称").fill("兼容主题");
  await button(page, "基础样式").click();
  await page.getByLabel("候选字号", { exact: true }).fill("16");
  await button(page, "当前场景").click();
  await page.getByLabel("候选字号", { exact: true }).fill("12");
  await addPortrait(page);
  await button(page, "保存").click();
  await button(page, "返回主题库").click();
  await button(page, "更多 兼容主题").click();
  await expect(page.locator(".tl-menu svg.lucide-share")).toHaveCount(2);
  const downloaded = page.waitForEvent("download");
  await button(page, "仅导出基础样式 (.toml)").click();
  const archive = await downloaded;
  expect(archive.suggestedFilename()).toBe("兼容主题.toml");
  await page.getByLabel("选择主题文件").setInputFiles(await archive.path());
  await expect(page.getByLabel("候选字号", { exact: true })).toHaveValue("16");
  await expect(page.locator("[data-portrait]")).toHaveCount(0);
  await expect(button(page, "升级排版")).toBeVisible();
});
