import { test, expect } from "@playwright/test";

test("the wizard waits for activation, offers a retry and keeps the model optional", async ({ page }) => {
  await page.route("http://zeta.test/**", route => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ path: path === "/" ? "dist/index.html" : `dist${path}` });
  });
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
