import { expect, test, type Page } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
});

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const preview = (page: Page) => page.getByRole("button", { name: /^演示输入/ });

for (const [width, height, rail] of [[1060, 720, 225], [880, 600, 65]]) {
  test(`all presets fit at ${width}×${height} and follow the panel appearance`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await page.goto("http://zeta.test/");
    await expect(page.locator("aside")).toHaveCSS("width", `${rail}px`);
    for (const [name, input, output] of [
      ["智能无感", "tijiao github", "提交 GitHub"],
      ["传统习惯", "shijie", "时节"],
      ["纯离线", "mingtianjian", "明天见"],
    ]) {
      await tab(page, name).click();
      for (const dark of [false, true]) {
        await expect(tab(page, name)).toHaveAttribute("aria-selected", "true");
        await expect(preview(page)).toContainText(input);
        await expect(preview(page)).toContainText(output);
        await expect(page.getByText("采纳纠错建议")).toHaveCount(name === "纯离线" ? 0 : 1);
        await expect(page.getByRole("combobox", { name: "纠错模型" })).toHaveCount(name === "纯离线" ? 0 : 1);
        await expect(page.getByText(/密码框和终端/)).toBeInViewport({ ratio: 1 });
        const layout = await page.locator(".quick-setup").evaluate(async setup => {
          const scroller = setup.parentElement!;
          const images = setup.querySelectorAll<HTMLImageElement>(".preview-keyboard img");
          await Promise.all(Array.from(images, image => image.decode()));
          return {
            overflow: scroller.scrollHeight - scroller.clientHeight + scroller.scrollWidth - scroller.clientWidth,
            up: images[0].currentSrc,
            down: images[1].currentSrc,
          };
        });
        expect(layout.overflow).toBe(0);
        const finish = dark ? "graphite" : "porcelain";
        expect(layout.up).toContain(finish + "-up");
        expect(layout.down).toContain(finish + "-down");
        await page.getByTitle(dark ? "切换浅色主题" : "切换深色主题").click();
      }
    }
  });
}

test("preview plays locally, restarts on repeat and resets when the preset changes", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-01-01T00:00:00Z") });
  await page.goto("http://zeta.test/");
  await expect(tab(page, "智能无感")).toHaveAttribute("aria-selected", "true");
  await page.clock.pauseAt(new Date("2026-01-01T00:01:00Z"));
  const artwork = await preview(page).locator("img").first().elementHandle();
  await page.keyboard.press("Space");
  await expect(preview(page)).toContainText("正在输入");
  await page.clock.runFor(350);
  await expect(preview(page)).toContainText("按空格转换");
  await page.keyboard.press("Space");
  await page.clock.runFor(750);
  await expect(preview(page)).toHaveAttribute("data-phase", "pressed");
  await expect(preview(page).locator("img").last()).toHaveCSS("opacity", "1");
  await page.clock.runFor(200);
  await expect(preview(page)).toContainText("提交 GitHub");
  await tab(page, "传统习惯").click();
  await preview(page).click();
  await page.clock.runFor(900);
  await expect(preview(page)).toContainText("世界");
  await expect(preview(page)).not.toContainText("时节");
  await tab(page, "纯离线").click();
  await page.clock.runFor(2500);
  await expect(preview(page)).toContainText("明天见");
  expect(await artwork!.evaluate(node => node.isConnected)).toBe(true);
  await expect(preview(page)).toHaveAttribute("data-phase", "idle");
});

test("Space and slash respect focused controls, shortcuts and the welcome dialog", async ({ page }) => {
  await page.setViewportSize({ width: 880, height: 600 });
  await page.goto("http://zeta.test/");
  await page.getByTitle("首次引导向导").click();
  await page.keyboard.press("/");
  await expect(page.locator("aside")).toHaveAttribute("data-collapsed", "true");
  await page.getByRole("button", { name: "跳过引导" }).click();
  await page.keyboard.press("/");
  const field = page.getByRole("textbox", { name: "搜索设置" });
  await expect(field).toBeFocused();
  await field.pressSequentially("AI /");
  await expect(field).toHaveValue("AI /");
  await expect(preview(page)).toHaveAttribute("data-phase", "idle");
  await field.fill("语境纠错");
  await expect(page.getByRole("navigation").getByRole("button")).toHaveCount(2);
  await field.press("Escape");
  await expect(field).toHaveValue("");
  await page.getByRole("button", { name: "显示键名" }).press("Space");
  await expect(page.locator("kbd", { hasText: "Backspace" })).toBeVisible();
  await expect(preview(page)).toHaveAttribute("data-phase", "idle");
  await page.getByTitle("收起侧栏").click();
  await expect(page.getByRole("button", { name: "系统体检" })).toBeVisible();
});

test("custom correction settings, model selection and reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("http://zeta.test/");
  const model = page.getByRole("combobox", { name: "纠错模型" });
  await model.selectOption("local_qwen3_1_7b");
  await tab(page, "自动回改").click();
  await expect(model).toHaveValue("local_qwen3_1_7b");
  await expect(page.getByRole("tablist", { name: "输入预设" }).getByRole("tab", { selected: true })).toHaveCount(0);
  await expect(page.getByText("采纳纠错建议")).toHaveCount(0);
  await tab(page, "传统弹窗").click();
  await preview(page).click();
  await expect(preview(page)).toHaveAttribute("data-phase", "committed");
  await page.getByRole("button", { name: "管理模型" }).click();
  await expect(page.getByRole("heading", { name: "模型分配" })).toBeVisible();
});

test("an unsuccessful preset change keeps the last confirmed state and can be retried", async ({ page }) => {
  await page.goto("http://zeta.test/");
  await expect(tab(page, "智能无感")).toHaveAttribute("aria-selected", "true");
  await page.evaluate(() => {
    Object.assign(window, { __TAURI_INTERNALS__: {
      invoke: () => Promise.reject("write failed"),
    } });
  });
  await tab(page, "传统习惯").click();
  await expect(page.getByRole("alert")).toContainText("write failed");
  await expect(tab(page, "智能无感")).toHaveAttribute("aria-selected", "true");
  await expect(preview(page)).toContainText("提交 GitHub");
  await page.evaluate("delete window.__TAURI_INTERNALS__");
  await tab(page, "传统习惯").click();
  await expect(tab(page, "传统弹窗")).toHaveAttribute("aria-selected", "true");
});

test("restoring neutral surfaces clears custom tint in both themes", async ({ page }) => {
  await page.goto("http://zeta.test/");
  await page.getByRole("button", { name: "面板主题" }).click();
  await tab(page, "自定义淡色").click();
  const bg = page.locator("main");
  await expect(bg).not.toHaveCSS("background-color", "rgb(247, 248, 250)");
  await page.getByTitle("切换深色主题").click();
  await tab(page, "中性色").click();
  await expect(bg).toHaveCSS("background-color", "rgb(37, 37, 39)");
  await page.reload();
  await expect(bg).toHaveCSS("background-color", "rgb(37, 37, 39)");
  await page.getByTitle("切换浅色主题").click();
  await expect(bg).toHaveCSS("background-color", "rgb(247, 248, 250)");
});

test("continuous edges resize with the surface and inset the stroke by one pixel", async ({ page }) => {
  await page.setViewportSize({ width: 1060, height: 720 });
  await page.goto("http://zeta.test/");
  const active = page.getByRole("button", { name: "常规与输入" }).locator(".panel-surface");
  const border = preview(page).locator(":scope > .panel-surface");
  const fill = border.locator(":scope > span");
  for (const surface of [active, border, fill, tab(page, "智能无感").locator(".panel-surface"),
    page.locator(".setup-group > .panel-surface").first(), page.locator("kbd > .panel-surface").first()]) {
    await expect(surface).toHaveCSS("clip-path", /^path\(.*[cC].*[aA].*[cC]/);
  }
  const path = () => border.evaluate(el => getComputedStyle(el).clipPath);
  const initial = await path();
  await page.getByTitle("收起侧栏").click();
  await expect.poll(path).not.toBe(initial);
  const outer = (await border.boundingBox())!;
  const inner = (await fill.boundingBox())!;
  expect(inner).toEqual({ x: outer.x + 1, y: outer.y + 1, width: outer.width - 2, height: outer.height - 2 });
  await page.getByTitle("展开侧栏").click();
  await expect.poll(path).toBe(initial);
});

test("missing correction model and remote reranking cannot appear as active offline protection", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, { __TAURI_INTERNALS__: {
      invoke: async (op: string) => {
        if (op === "get_status") return {
          input_mode: "stream_replace", semantic_enabled: false, llm_profile: "cloud",
        };
        if (op === "get_models") return {
          available_profiles: ["cloud"], semantic_profile: "disabled", models: [],
          profiles: [{ name: "cloud", model: "sample", is_local: false }],
        };
        if (op === "get_doctor") return { ok: true, checks: [] };
        if (op === "get_config" || op === "get_stats" || op === "get_assets") return {};
        throw new Error(op);
      },
    } });
  });
  await page.goto("http://zeta.test/");
  await expect(tab(page, "智能无感")).toBeDisabled();
  await expect(tab(page, "传统习惯")).toBeDisabled();
  await expect(tab(page, "纯离线")).toHaveCount(0);
  await expect(page.getByText(/实时选词仍使用远程模型/)).toBeVisible();
  await expect(page.getByRole("combobox", { name: "纠错模型" })).toHaveValue("");
  await expect(page.getByRole("button", { name: "管理模型" })).toBeEnabled();
});
