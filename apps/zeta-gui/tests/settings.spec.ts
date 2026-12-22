import { test, expect, type Page } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  // Exercise the production bundle with the GUI's built-in browser preview data.
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
  await page.goto("http://zeta.test/");
  await page.getByRole("button", { name: "语音输入" }).click();
  await page.getByRole("switch", { name: "自动上屏" }).waitFor();
});

// Hold the IPC response so even a one-frame flash is observable.
async function pauseSave(page: Page) {
  await page.evaluate(() => {
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        invoke: (op: string) => {
          if (op !== "update_runtime_config") throw new Error(op);
          return new Promise((_, reject) => {
            Object.assign(window, { failSave: () => reject("test write failure") });
          });
        },
      },
    });
  });
}

test("saving a recording setting never dims unrelated controls", async ({ page }) => {
  const controls = page.locator('button[aria-label^="配置 "], button[aria-label^="设为当前服务 "], [aria-label="启用语音输入"]');
  const opacity = () => controls.evaluateAll(nodes => nodes.map(n => getComputedStyle(n).opacity));
  const initial = await opacity();
  await pauseSave(page);
  const mode = page.getByRole("tab", { name: "单击切换" });
  await mode.click();
  await expect(mode).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("button", { name: "配置 OpenRouter" })).toBeDisabled();
  expect(await opacity()).toEqual(initial);
  await page.evaluate("window.failSave()");
  await expect(page.getByRole("alert")).toContainText("test write failure");
  await expect(mode).toHaveAttribute("aria-selected", "false");
});

test("a pending provider save locks the form without flashing or dismissing it", async ({ page }) => {
  await page.getByRole("button", { name: "配置 OpenRouter" }).click();
  const model = page.getByLabel("模型 ID");
  await model.fill("new-model");
  await pauseSave(page);
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(model).toBeDisabled();
  expect(await model.evaluate(el => getComputedStyle(el).opacity)).toBe("1");
  await page.evaluate("window.failSave()");
  await expect(model).toBeEnabled();
  await expect(model).toHaveValue("new-model");
  await page.getByRole("button", { name: "取消" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
});

test("toggling automatic insertion keeps the next row in place", async ({ page }) => {
  const advanced = page.getByRole("button", { name: /高级设置/ });
  const bounds = await advanced.boundingBox();
  await page.getByRole("switch", { name: "自动上屏" }).click();
  await expect(page.getByText("Alt + Enter 确认")).toBeVisible();
  expect(await advanced.boundingBox()).toEqual(bounds);
});

test("recording a shortcut keeps the input device row in place", async ({ page }) => {
  const device = page.getByRole("combobox", { name: /输入设备/ });
  const bounds = await device.boundingBox();
  await page.getByRole("button", { name: /录入快捷键/ }).click();
  await expect(page.getByRole("status").filter({ hasText: "Esc" })).toBeVisible();
  expect(await device.boundingBox()).toEqual(bounds);
});

test("editing seconds in a short window does not scroll the page on validation", async ({ page }) => {
  await page.setViewportSize({ width: 880, height: 600 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.getByRole("button", { name: /高级设置/ }).click();
  const input = page.getByRole("spinbutton", { name: /单次录音上限/ });
  await input.click();
  const bounds = await input.boundingBox();
  await input.fill("1");
  await expect(input).toHaveAttribute("aria-invalid", "true");
  await expect(page.getByText(/请输入 5–300/)).toBeInViewport();
  expect(await input.boundingBox()).toEqual(bounds);
});

test("showing the key storage notice keeps the focused field stationary", async ({ page }) => {
  await page.getByRole("button", { name: "配置 OpenRouter" }).click();
  await expect(page.getByRole("dialog")).toHaveCSS("transform", "none");
  const key = page.getByLabel("API Key", { exact: true });
  await key.click();
  const bounds = await key.boundingBox();
  await key.fill("example");
  await expect(page.getByText(/密钥将写入/)).toBeVisible();
  expect(await key.boundingBox()).toEqual(bounds);
});

test("reduced motion keeps the blurred backdrop without animating the dialog", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.getByRole("button", { name: "配置 OpenRouter" }).click();
  const dialog = page.locator("dialog");
  await expect(dialog).toBeFocused();
  await expect(page.locator("#root")).toHaveCSS("filter", /blur\(/);
  expect(await dialog.evaluate(el => el.getAnimations().length)).toBe(0);
  await page.getByRole("button", { name: "关闭", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator("#root")).toHaveCSS("filter", "none");
});

for (const section of ["语音输入", "AI 模型"]) {
  test(section + " blurs the page and finishes both transitions before unmount", async ({ page }) => {
    if (section === "AI 模型") await page.getByRole("button", { name: section }).click();
    const opener = page.getByRole("button", { name: section === "AI 模型" ? "编辑" : "配置 OpenRouter" }).first();
    const dialog = page.locator("dialog");
    await page.evaluate(() => {
      document.addEventListener("transitionend", event => {
        if (event.target instanceof HTMLDialogElement && !event.pseudoElement && event.propertyName === "opacity") {
          performance.mark("dialog-motion");
        }
      });
    });
    await opener.click();
    await expect(dialog).toBeVisible();
    await expect(page.locator("#root")).toHaveCSS("filter", /blur\(/);
    const transitions = () => page.evaluate(() => performance.getEntriesByName("dialog-motion").length);
    await expect.poll(transitions).toBe(1);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    expect(await transitions()).toBe(2);
    await expect(page.locator("#root")).toHaveCSS("filter", "none");
    await expect(opener).toBeFocused();
  });
}
