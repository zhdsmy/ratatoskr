// Adapted from bifrost (MIT): web/test/fixture.mjs.
import assert from "node:assert/strict";
import { once } from "node:events";
import { chromium } from "playwright-core";
import { createPreviewServer } from "../preview/server.mjs";

export async function openPreview(t, options = {}) {
  const { viewport = { width: 1100, height: 900 }, colorScheme = "light", reducedMotion = "reduce", ...serverOptions } = options;

  const server = createPreviewServer({ asyncStepMs: 40, ...serverOptions });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const origin = `http://127.0.0.1:${server.address().port}`;
  // Hooks are not covered by the test timeout: bound each one, and do not let
  // server.close wait for the browser's sockets.
  t.after(() => new Promise((resolve) => {
    server.close(() => resolve());
    server.closeAllConnections();
  }), { timeout: 10000 });

  const browser = await chromium.launch();
  t.after(() => browser.close(), { timeout: 10000 });
  const context = await browser.newContext({ viewport, colorScheme, reducedMotion });
  const page = await context.newPage();
  page.setDefaultTimeout(8000);

  const errors = [];
  const external = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    const parsed = new URL(r.url());
    if (parsed.protocol.startsWith("http") && parsed.origin !== origin) external.push(r.url());
  });
  t.after(() => {
    assert.deepEqual(errors, [], `unexpected page errors: ${errors.join("; ")}`);
    assert.deepEqual(external, [], `unexpected external requests: ${external.join(", ")}`);
  });

  return { browser, context, page, server, origin, url: `${origin}/Module_ratatoskr.asp` };
}

export async function ready(page) {
  await page.locator("#ratatoskr-ui-lang:not([disabled])").waitFor();
}

export async function choose(page, label, option) {
  await page.getByRole("combobox", { name: label, exact: true }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
}

export async function clickTab(page, name) {
  await page.getByRole("tab", { name, exact: true }).click();
}
