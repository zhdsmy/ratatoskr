// Adapted from bifrost (MIT): web/scripts/capture-screenshots.mjs.
// Captures the page into the gitignored web/test-results/shots/. The shots are
// listed per area in scripts/shots/*.mjs; `npm run screenshots -- home notify`
// captures only those areas.
import { once } from "node:events";
import { mkdir, readdir } from "node:fs/promises";
import { resolve } from "node:path";
import { chromium } from "playwright-core";
import { createPreviewServer } from "../preview/server.mjs";
import { en } from "../src/i18n/en.ts";
import { zhCN } from "../src/i18n/zh-CN.ts";

const OUT = resolve(import.meta.dirname, "../test-results/shots");
await mkdir(OUT, { recursive: true });

const browser = await chromium.launch();

/**
 * One screenshot. `tab` is a tab ID (`tab.<id>` in the dictionaries), `width`
 * the viewport, `host` the width of the plugin's area (754 px in the 1000 px
 * firmware page), `server` the preview options, `after` what to do on the tab.
 */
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
    await page.getByRole("tab", { name: (lang === "en" ? en : zhCN)[`tab.${tab}`], exact: true }).click();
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
  const only = process.argv.slice(2);
  const dir = resolve(import.meta.dirname, "shots");
  for (const file of (await readdir(dir)).filter((f) => f.endsWith(".mjs")).sort()) {
    if (only.length && !only.includes(file.slice(0, -4))) continue;
    const { default: shots } = await import(resolve(dir, file));
    await shots(capture);
  }
} finally {
  await browser.close();
}
