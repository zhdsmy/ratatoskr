// Adapted from bifrost (MIT): web/test/fixture.mjs.
import assert from "node:assert/strict";
import { once } from "node:events";
import { test } from "node:test";
import { chromium } from "playwright-core";
import { createPreviewServer } from "../preview/server.mjs";
import { en } from "../src/i18n/en.ts";
import { zhCN as zh } from "../src/i18n/zh-CN.ts";

// The dictionaries: a test that reads text owned by another page looks it up
// here by key, so rewording that page does not break the test.
export { en, zh };

/** `zh[key]` with its placeholders filled. */
export function tr(key, vars = {}) {
  return zh[key].replace(/\{(\w+)\}/g, (match, name) => (name in vars ? String(vars[name]) : match));
}

const quote = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/**
 * `zh[key]` as a pattern. A placeholder takes its value from `vars` (text, or
 * a RegExp for its shape); one that is not given matches any text. `whole`
 * false finds it inside a longer text.
 */
export function trRe(key, vars = {}, whole = true) {
  const body = zh[key].split(/(\{\w+\})/).map((part) => {
    const name = part.match(/^\{(\w+)\}$/)?.[1];
    if (name === undefined) return quote(part);
    if (!(name in vars)) return ".+";
    return vars[name] instanceof RegExp ? vars[name].source : quote(String(vars[name]));
  }).join("");
  return new RegExp(whole ? `^${body}$` : body);
}

export const CJK = /[㐀-鿿　-〿＀-￯]/u;
// Headless runs use chromium_headless_shell; probe by launching it once.
const hasBrowser = await chromium.launch().then(
  (b) => b.close().then(() => true),
  () => false,
);
export const browserTest = (name, fn) => test(name, { skip: hasBrowser ? false : "no local Playwright Chromium" }, fn);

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

/** The element at the centre of `locator` is the locator's element or inside it (shadow root hit test). */
export function hits(locator) {
  return locator.evaluate((el) => {
    const r = el.getBoundingClientRect();
    const hit = el.getRootNode().elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    return hit !== null && (hit === el || el.contains(hit));
  });
}

/** A second tab on the same preview, with its own check for external requests. */
export async function otherPage(t, context, origin) {
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  const external = [];
  page.on("request", (r) => {
    const parsed = new URL(r.url());
    if (parsed.protocol.startsWith("http") && parsed.origin !== origin) external.push(r.url());
  });
  t.after(() => assert.deepEqual(external, [], `unexpected external requests: ${external.join(", ")}`));
  return page;
}

/** Waits until `fn` is true. */
export async function until(fn, what, ms = 8000) {
  const end = Date.now() + ms;
  while (!(await fn())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

/**
 * Runs in the page (`page.evaluate(layoutProblems)`): what overflows the plugin's
 * area, and which address or port is cut. An empty list is a layout that fits.
 */
export function layoutProblems() {
  const host = document.getElementById("ratatoskr-app");
  const main = host.shadowRoot.querySelector("main");
  const box = main.getBoundingClientRect();
  const bad = [];
  if (host.scrollWidth > host.clientWidth) bad.push(`host ${host.scrollWidth} > ${host.clientWidth}`);
  if (main.scrollWidth > main.clientWidth) bad.push(`main ${main.scrollWidth} > ${main.clientWidth}`);
  const clippers = (el) => {
    const out = [];
    for (let p = el.parentElement; p && p !== main; p = p.parentElement) {
      if (getComputedStyle(p).overflowX !== "visible") out.push(p);
    }
    return out;
  };
  const describe = (el) => `<${el.tagName.toLowerCase()}> "${el.textContent.slice(0, 40)}"`;
  for (const el of main.querySelectorAll("*")) {
    const r = el.getBoundingClientRect();
    // Visually hidden inputs and labels are 1 px.
    if (r.width <= 1 || r.height <= 1) continue;
    const scroller = clippers(el).find((p) => ["auto", "scroll"].includes(getComputedStyle(p).overflowX));
    if (!scroller && (r.right > box.right + 1 || r.left < box.left - 1)) bad.push(`${describe(el)} leaves the page`);
    if (el.children.length === 0 && /\d{1,3}(?:\.\d{1,3}){3}:\d{1,5}/.test(el.textContent)) {
      if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX !== "visible") bad.push(`${describe(el)} is cut`);
      for (const p of clippers(el)) {
        const c = p.getBoundingClientRect();
        if (r.right > c.right + 1 || r.left < c.left - 1) bad.push(`${describe(el)} is clipped by <${p.tagName.toLowerCase()}>`);
      }
    }
  }
  return [...new Set(bad)];
}

/** Opens the folded section called `title` (an `<Advanced>`) inside `scope`, a page or a locator. */
export async function unfold(scope, title) {
  await scope.getByRole("button", { name: `${zh["common.expand"]} ${title}`, exact: true }).click();
}

// Navigation. Where a thing sits on the page may change; a test that only
// needs to get there calls these, and the page that moves it updates them.

/** Opens the home page, which lists the rules (or the first-run guide without any). */
export async function openRules(page) {
  await clickTab(page, zh["tab.overview"]);
}

/** Opens the add wizard. */
export async function openAddWizard(page) {
  await openRules(page);
  await page.getByRole("button", { name: zh["rules.new"], exact: true }).click();
  await page.getByRole("heading", { name: zh["wizard.title"], exact: true }).waitFor();
}

/** Opens the rule editor on a blank new rule. */
export async function openBlankRule(page) {
  await openAddWizard(page);
  await page.getByRole("button", { name: zh["wizard.blank"], exact: true }).click();
  await page.getByRole("heading", { name: zh["rules.newTitle"], exact: true }).waitFor();
}

/** Opens the editor of the rule called `name`; `last` picks the newest of several. */
export async function openRuleEditor(page, name, { last = false } = {}) {
  await openRules(page);
  const rows = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: tr("rules.enableN", { name }), exact: true }) });
  await (last ? rows.last() : rows).getByRole("button", { name: zh["common.edit"], exact: true }).click();
}

/** In the open rule editor: the row of the step the page shows as `name`. */
export function stepRow(page, name) {
  return page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: tr("rule.stepEnabled", { name }) }) });
}

/** In the open rule editor: the switch of every step. */
export function stepSwitches(page) {
  return page.getByRole("switch", { name: trRe("rule.stepEnabled") });
}

/** Opens the Lucky import. */
export async function openLucky(page) {
  await openAddWizard(page);
  await page.getByRole("button", { name: zh["lucky.open"], exact: true }).click();
}

/** Leaves the Lucky import: back to the list of rules. */
export async function closeLucky(page) {
  const main = page.getByRole("main");
  await main.getByRole("button", { name: zh["common.close"], exact: true }).click();
  await main.getByRole("button", { name: zh["common.cancel"], exact: true }).click();
}

/** Saves another notification delay from `page`: a newer config version. */
export async function saveElsewhere(page, url) {
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  await page.getByLabel(zh["notify.downAfter"], { exact: true }).fill("12");
  await page.getByRole("button", { name: zh["common.save"], exact: true }).click();
  await page.getByText(zh["save.done"], { exact: true }).first().waitFor();
}
