// Adapted from bifrost (MIT): web/scripts/capture-screenshots.mjs.
// Captures every tab in dark and light at 1000 px and 420 px, plus a few
// extra states (the run record also at a 754 px host, the plugin's area in the
// 1000 px firmware page), into the gitignored web/test-results/shots/.
import { once } from "node:events";
import { mkdir } from "node:fs/promises";
import { resolve } from "node:path";
import { chromium } from "playwright-core";
import { createPreviewServer } from "../preview/server.mjs";

const OUT = resolve(import.meta.dirname, "../test-results/shots");
await mkdir(OUT, { recursive: true });

const TABS = {
  "zh-CN": { overview: "概览", rules: "规则", apps: "应用", channels: "通知", settings: "设置", diagnostics: "诊断" },
  en: { overview: "Overview", rules: "Rules", apps: "Apps", channels: "Notifications", settings: "Settings", diagnostics: "Diagnostics" },
};

const browser = await chromium.launch();

async function capture(name, { lang = "zh-CN", mode = "dark", width = 1000, host, tab = "overview", server: serverOptions = {}, after } = {}) {
  const server = createPreviewServer({ lang, mode, asyncStepMs: 50, ...serverOptions });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const context = await browser.newContext({
    viewport: { width, height: 900 },
    colorScheme: mode === "light" ? "light" : "dark",
    reducedMotion: "reduce",
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  try {
    await page.goto(`http://127.0.0.1:${server.address().port}/Module_ratatoskr.asp`);
    await page.locator("#ratatoskr-ui-lang:not([disabled])").waitFor();
    if (host) await page.evaluate((w) => (document.getElementById("ratatoskr-app").style.width = `${w}px`), host);
    await page.getByRole("tab", { name: TABS[lang][tab], exact: true }).click();
    if (after) await after(page);
    await page.waitForTimeout(250);
    await page.screenshot({ path: resolve(OUT, `${name}.png`), animations: "disabled", fullPage: true });
    if (errors.length) throw new Error(`${name}: page errors: ${errors.join("; ")}`);
    console.log(`${name}.png`);
  } finally {
    await context.close();
    await new Promise((r) => {
      server.close(() => r());
      server.closeAllConnections();
    });
  }
}

try {
  for (const tab of Object.keys(TABS["zh-CN"])) {
    for (const mode of ["dark", "light"]) {
      for (const width of [1000, 420]) {
        await capture(`${tab}-${mode}-${width}`, { tab, mode, width });
      }
    }
  }
  const editRule = async (page) => {
    await page.getByRole("button", { name: /^(编辑|Edit)$/ }).first().click();
  };
  await capture("rule-editor-dark-1000", { tab: "rules", after: editRule });
  await capture("rule-editor-light-420", { tab: "rules", mode: "light", width: 420, after: editRule });
  await capture("rule-editor-en-1000", { lang: "en", tab: "rules", after: editRule });
  const openRecord = async (page) => {
    await page.getByRole("button", { name: /^(执行记录|Run record)$/ }).first().click();
  };
  await capture("run-record-dark-1000", { tab: "rules", after: openRecord });
  await capture("run-record-light-754", { tab: "rules", mode: "light", host: 754, after: openRecord });
  await capture("run-record-dark-420", { tab: "rules", width: 420, after: openRecord });
  await capture("run-record-en-dark-754", { lang: "en", tab: "rules", host: 754, server: { warning: true }, after: openRecord });
  await capture("lucky-import-dark-1000", {
    tab: "rules",
    after: (page) => page.getByRole("button", { name: "从 Lucky 导入" }).click(),
  });
  await capture("channel-editor-dark-1000", {
    tab: "channels",
    after: (page) => page.getByRole("button", { name: "编辑" }).first().click(),
  });
  await capture("diagnostics-run-dark-1000", {
    tab: "diagnostics",
    after: async (page) => {
      await page.getByRole("button", { name: "运行检查" }).click();
      await page.getByRole("button", { name: "开始检测" }).click();
      await page.getByText("端口受限锥形", { exact: false }).first().waitFor();
    },
  });
  // A PREROUTING rule that may catch some traffic (DNAT still complete), and one that catches it all.
  await capture("overview-warning-dark-1000", { server: { warning: true } });
  await capture("overview-shadowed-dark-1000", { server: { shadowed: true } });
  await capture("run-record-shadowed-dark-754", { tab: "rules", host: 754, server: { shadowed: true }, after: openRecord });
  await capture("overview-disabled-light-1000", { mode: "light", server: { enabled: false, running: false } });
  await capture("overview-en-dark-420", { lang: "en", width: 420 });
  await capture("settings-en-light-1000", { lang: "en", mode: "light", tab: "settings" });
  await capture("channels-en-dark-1000", { lang: "en", tab: "channels" });
  await capture("diagnostics-en-dark-1000", { lang: "en", tab: "diagnostics" });
} finally {
  await browser.close();
}
