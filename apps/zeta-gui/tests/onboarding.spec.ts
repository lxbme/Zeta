import { test, expect } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
});

test("the sidebar and welcome screen follow the panel theme", async ({ page }) => {
  await page.goto("http://zeta.test/");
  const logo = page.getByRole("img", { name: "Zeta", exact: true });
  await expect(logo).toBeVisible();
  await expect(page.locator('head link[rel="icon"]')).toHaveAttribute("type", "image/svg+xml");
  await page.getByTitle("首次引导向导").click();
  const mark = page.getByRole("dialog", { name: "首次引导向导" }).locator('img[alt=""]');
  await expect(mark).toBeVisible();

  async function checkArtwork(fill: string) {
    for (const [image, box] of [[logo, "0 0 120 32"], [mark, "0 0 32 32"]] as const) {
      const artwork = await image.evaluate(async (element: HTMLImageElement) => {
        await element.decode();
        const svg = await (await fetch(element.currentSrc)).text();
        const root = new DOMParser().parseFromString(svg, "image/svg+xml").documentElement;
        return { box: root.getAttribute("viewBox"), fill: root.getAttribute("fill") };
      });
      expect(artwork).toEqual({ box, fill });
    }
  }

  await checkArtwork("#000000");
  await page.getByTitle("切换到深色主题").click();
  await checkArtwork("#FFFFFF");
  await page.getByTitle("切换到浅色主题").click();
  await checkArtwork("#000000");
});

test("setup opens onboarding once even when the saved setup is complete", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, {
      __ZETA_ONBOARDING__: true,
      __TAURI_INTERNALS__: {
        invoke: async (op: string) => {
          if (op === "get_config") return { onboarding_completed: true };
          if (op === "get_models") return { models: [], mirror: "hf_mirror" };
          if (op === "get_status") return { pinyin_engine: "librime", active_sessions: 0 };
          if (op === "get_stats" || op === "update_runtime_config") return {};
          throw new Error(op);
        },
      },
    });
  });
  await page.goto("http://zeta.test/");
  const welcome = page.getByRole("heading", { name: "欢迎使用 Zeta 输入法" });
  await expect(welcome).toBeVisible();
  await page.getByRole("button", { name: "跳过引导" }).click();
  await expect(welcome).toBeHidden();
  await expect(page.getByRole("button", { name: "服务在线" })).toHaveAccessibleDescription(/librime · 0 个会话/);
});

test("GGUF download shows connection, progress, failure and retry in the wizard", async ({ page }) => {
  await page.goto("http://zeta.test/");
  await page.getByTitle("首次引导向导").click();
  await page.getByRole("button", { name: /2. AI/ }).click();
  await page.evaluate(() => {
    const entry = { id: "qwen3-1.7b-q4", display_name: "Qwen3 1.7B", size_mb: 1056 };
    const task = { model_id: entry.id, status: "downloading", downloaded_bytes: 0, total_bytes: 0, error: "" };
    let firstPoll = true;
    Object.assign(window, {
      task,
      __TAURI_INTERNALS__: {
        invoke: async (op: string, args: { modelId: string; mirror: string }) => {
          if (op === "download_model" && args.modelId === entry.id) {
            if (task.status === "failed" && args.mirror !== "hugging_face") throw new Error("wrong source");
            task.status = "downloading";
            task.error = "";
            return "accepted";
          }
          if (op === "get_models") {
            if (firstPoll) {
              firstPoll = false;
              throw new Error("transient IPC failure");
            }
            return {
              active_download: { ...task },
              models: [{ entry, installed: task.status === "completed" }],
              server_bin_found: true,
            };
          }
          throw new Error(op);
        },
      },
    });
  });
  await page.getByRole("button", { name: "下载模型" }).click();
  const bar = page.getByRole("progressbar", { name: "模型下载" });
  await expect(bar).toBeVisible();
  await expect(page.getByText("正在连接下载源")).toBeVisible();
  await page.evaluate("Object.assign(window.task, { downloaded_bytes: 1048576, total_bytes: 4194304 })");
  await expect(bar).toHaveAttribute("aria-valuenow", "25");
  await expect(page.getByText(/1\.0 MB \/ 4\.0 MB/)).toBeVisible();
  await page.evaluate("Object.assign(window.task, { status: 'failed', error: 'HTTP 404' })");
  await expect(page.getByRole("alert")).toContainText("HTTP 404");
  await expect(bar).toBeHidden();
  await page.getByRole("combobox", { name: "模型下载源" }).selectOption("hugging_face");
  await page.getByRole("button", { name: "重试下载" }).click();
  await expect(page.getByRole("alert")).toBeHidden();
  await page.evaluate("window.task.status = 'completed'");
  await expect(page.getByRole("button", { name: "立即启用" })).toBeVisible();
  await expect(bar).toBeHidden();
});

test("llama.cpp runtime progress survives an unknown size and a failed install", async ({ page }) => {
  await page.goto("http://zeta.test/");
  await page.getByTitle("首次引导向导").click();
  await page.getByRole("button", { name: /2. AI/ }).click();
  await page.evaluate(() => {
    const task = { kind: "llama_runtime", stage: "resolving", message: "查询版本", downloaded_bytes: 0, total_bytes: 0 };
    Object.assign(window, {
      task,
      __TAURI_INTERNALS__: {
        invoke: async (op: string) => {
          if (op === "install_llama_runtime") return "accepted";
          if (op === "get_assets") return { active_task: { ...task } };
          if (op === "get_models") return { models: [], server_bin_found: true };
          throw new Error(op);
        },
      },
    });
  });
  await page.getByRole("button", { name: "一键安装运行时" }).click();
  const bar = page.getByRole("progressbar", { name: "运行时下载" });
  await expect(bar).toBeVisible();
  await expect(bar).not.toHaveAttribute("aria-valuenow");
  await page.evaluate("Object.assign(window.task, { stage: 'downloading', downloaded_bytes: 50, total_bytes: 100 })");
  await expect(bar).toHaveAttribute("aria-valuenow", "50");
  await page.evaluate("Object.assign(window.task, { stage: 'failed', error: '连接超时' })");
  await expect(page.getByRole("alert")).toContainText("连接超时");
  await page.getByRole("button", { name: "重试安装运行时" }).click();
  await page.evaluate("Object.assign(window.task, { stage: 'completed', error: null })");
  await expect(page.getByText("已安装", { exact: true })).toBeVisible();
  await expect(bar).toBeHidden();
});

test("the wizard waits for activation, offers a retry and keeps the model optional", async ({ page }) => {
  await page.goto("http://zeta.test/");
  await page.getByTitle("首次引导向导").click();
  await page.evaluate(() => {
    const attempts: boolean[] = [];
    let firstPoll = true;
    const state = { stage: "activating", attempts, offline: false };
    Object.assign(window, {
      task: state,
      __TAURI_INTERNALS__: {
        invoke: async (op: string, args: { includeWanxiang: boolean }) => {
          if (state.offline && op === "get_assets") throw new Error("connection refused");
          if (op === "get_status") return { window_tracker: "sway", pinyin_engine: "librime" };
          if (op === "install_rime_dict") {
            attempts.push(args.includeWanxiang);
            state.stage = "activating";
            return "test";
          }
          if (op === "get_assets" && firstPoll) {
            firstPoll = false;
            throw new Error("transient IPC failure");
          }
          if (op === "get_assets") return {
            rime_schema: "pinyin_simp",
            rime_schema_ready: true,
            rime_ice_installed: state.stage === "completed",
            active_task: {
              kind: "rime_dict", stage: state.stage,
              message: state.stage === "completed" ? "雾凇拼音已启用" : "正在验证输入",
              error: state.stage === "failed" ? "词库校验失败" : null,
            },
          };
          throw new Error(op);
        },
      },
    });
  });
  await page.getByRole("button", { name: /一键安装|重新安装|重新拉取/ }).click();
  const next = page.getByRole("button", { name: "下一步" });
  await expect(next).toBeDisabled();
  await expect(page.getByRole("button", { name: /2. AI/ })).toBeDisabled();
  await page.evaluate("window.task.stage = 'failed'");
  await expect(page.getByText("词库校验失败")).toBeVisible();
  await page.getByRole("checkbox", { name: /万象/ }).uncheck();
  await page.getByRole("button", { name: /重试/ }).click();
  await expect(next).toBeDisabled();
  expect(await page.evaluate("window.task.attempts")).toEqual([true, false]);
  await page.evaluate("window.task.stage = 'completed'");
  await expect(page.getByText("雾凇拼音已启用")).toBeVisible();
  await expect(next).toBeEnabled();
  await page.evaluate("window.task.offline = true");
  await page.getByRole("button", { name: "重新安装" }).click();
  await expect(page.getByText("无法确认安装结果")).toBeVisible({ timeout: 8000 });
  await expect(page.getByText("未连接", { exact: true })).toBeVisible();
  await page.evaluate("window.task.offline = false");
  await page.getByRole("button", { name: "重试安装" }).click();
  await page.evaluate("window.task.stage = 'completed'");
  await expect(page.getByText("雾凇拼音已启用")).toBeVisible();
  await expect(page.getByText("在线", { exact: true }).first()).toBeVisible();
});
