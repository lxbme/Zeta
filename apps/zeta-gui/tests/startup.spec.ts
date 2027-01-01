import { expect, test } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
});

for (const [name, saved, legacy, appearance] of [
  ["dark", '{"appearance":"dark"}', "light", "dark"],
  ["legacy dark", null, "dark", "dark"],
  ["light overriding legacy", '{"appearance":"light"}', "dark", "light"],
  ["invalid preference", "{", null, "light"],
] as const) {
  test(`${name} paints the correct background before the app bundle runs`, async ({ page }) => {
    await page.addInitScript(([saved, legacy]) => {
      if (saved) localStorage.setItem("zeta-gui-panel-theme", saved);
      if (legacy) localStorage.setItem("zeta-gui-ui-theme", legacy);
    }, [saved, legacy]);
    await page.route("**/*.js", route => route.abort());
    await page.goto("http://zeta.test/");
    await expect(page.locator("#root")).toBeEmpty();
    expect(await page.evaluate(() => getComputedStyle(document.documentElement).colorScheme)).toBe(appearance);
    await expect(page.locator("body")).toHaveCSS("background-color",
      appearance === "dark" ? "rgb(37, 37, 39)" : "rgb(247, 248, 250)");
  });
}

test("startup shows a pending connection until the service actually fails", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        invoke: async (op: string) => {
          if (op === "get_models") return { models: [], mirror: "hf_mirror" };
          if (op === "get_status") return new Promise((_, reject) => {
            Object.assign(window, { disconnect: () => reject("offline") });
          });
          throw new Error("offline");
        },
      },
    });
  });
  await page.goto("http://zeta.test/");
  const sidebar = page.locator("aside");
  await expect(sidebar.getByText("连接中…")).toBeVisible();
  await page.getByRole("button", { name: "面板主题" }).click();
  await expect(page.getByRole("heading", { name: "明暗主题" })).toBeVisible();
  await page.evaluate("window.disconnect()");
  await expect(sidebar.getByText("服务离线")).toBeVisible();
  await expect(page.getByRole("button", { name: "重试" })).toBeEnabled();
});

test("a pending health check leaves settings and the lexicon usable", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        invoke: async (op: string) => {
          switch (op) {
            case "get_status": return { pinyin_engine: "librime", active_sessions: 1 };
            case "get_config": return { onboarding_completed: true };
            case "get_models": return { models: [], mirror: "hf_mirror" };
            case "get_assets":
            case "get_stats":
            case "get_theme": return {};
            case "get_user_words": return ["words.txt", "Zeta\n"];
            case "list_memory": return [];
            case "get_doctor": return new Promise(resolve => {
              Object.assign(window, { finishDoctor: () => resolve({
                ok: true, protocol_version: 1, daemon_version: "0.3.3",
                checks: [{ id: "pinyin", title: "Pinyin Engine", status: "ok", detail: "Ready" }],
              }) });
            });
            default: throw new Error(op);
          }
        },
      },
    });
  });
  await page.goto("http://zeta.test/");
  await expect(page.getByRole("button", { name: "服务在线" })).toHaveAccessibleDescription(/librime · 1 个会话/);
  await expect(page.getByRole("button", { name: "系统体检" })).toHaveAccessibleDescription(/检测中/);
  await page.getByRole("button", { name: "词库与记忆" }).click();
  await page.getByRole("tab", { name: /自定义热词/ }).click();
  await expect(page.locator("textarea")).toHaveValue("Zeta\n");
  await page.getByRole("button", { name: "系统体检" }).click();
  await expect(page.getByRole("button", { name: "重新检测" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "刷新", exact: true })).toBeEnabled();
  await page.evaluate("window.finishDoctor()");
  await expect(page.getByText("Pinyin Engine")).toBeVisible();
  await expect(page.getByRole("button", { name: "重新检测" })).toBeEnabled();
});

test("the dashboard and theme library load their scripts on first visit", async ({ page }) => {
  const scripts = new Set<string>();
  page.on("request", request => {
    if (request.resourceType() === "script") scripts.add(request.url());
  });
  await page.goto("http://zeta.test/");
  await expect(page.getByRole("heading", { name: "输入预设" })).toBeVisible();
  for (const [tab, content] of [["使用统计", "按键总数"], ["胶囊外观", "新建主题"]]) {
    const before = scripts.size;
    await page.getByRole("button", { name: tab, exact: true }).click();
    await expect(page.getByText(content, { exact: true }).first()).toBeVisible();
    expect(scripts.size).toBeGreaterThan(before);
  }
});

test("opening a lazy page keeps the current settings visible until it is ready", async ({ page }) => {
  await page.goto("http://zeta.test/");
  const current = page.getByRole("heading", { name: "输入预设" });
  await expect(current).toBeVisible();
  let resume!: () => void;
  const pending = new Promise<void>(resolve => { resume = resolve; });
  await page.route("**/*.js", async route => {
    await pending;
    await route.fallback();
  });
  const request = page.waitForRequest("**/*.js");
  await page.getByRole("button", { name: "胶囊外观", exact: true }).click();
  await request;
  try {
    expect(await current.isVisible()).toBe(true);
  } finally {
    resume();
  }
  await expect(page.getByRole("heading", { name: "主题库" })).toBeVisible();
});
