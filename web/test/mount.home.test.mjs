// The home page in a browser: the conclusion with what needs the user, the
// rules, and how the add wizard and the rule editor take their place.
import assert from "node:assert/strict";
import { browserTest, choose, clickTab, en, layoutProblems, openAddWizard, openBlankRule, openPreview, openRuleEditor, ready, stepRow, tr, unfold, until, zh } from "./fixture.mjs";

async function open(t, options) {
  const preview = await openPreview(t, options);
  await preview.page.goto(preview.url);
  await ready(preview.page);
  return preview.page;
}
const button = (scope, key, vars) => scope.getByRole("button", { name: tr(key, vars), exact: true });
const card = (page, name) => page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: tr("rules.enableN", { name }), exact: true }) });
/** Waits until the focused element is `locator`'s. */
const focused = (locator) => until(() => locator.evaluate((el) => el.getRootNode().activeElement === el), "the focus arrives");

browserTest("five tabs; every rule shows its state, addresses and last sync on the home page", async (t) => {
  const page = await open(t);
  assert.deepEqual(
    await page.getByRole("tab").allTextContents(),
    ["tab.overview", "tab.apps", "tab.channels", "tab.settings", "tab.diagnostics"].map((k) => zh[k]),
  );
  const plex = card(page, "Plex");
  for (const text of ["TCP", zh["phase.mapped"], "203.0.113.45:41007", "192.168.77.20:32400", zh["overview.targetOk"], zh["summary.badge.ok"]]) {
    await plex.getByText(text, { exact: true }).waitFor();
  }
  // A disabled rule still says where it would forward to, and nothing about an address.
  const off = card(page, "游戏主机");
  await off.getByText(zh["phase.disabled"], { exact: true }).waitFor();
  await off.getByText(tr("rules.dnatFollow", { host: "192.168.77.30" }), { exact: true }).waitFor();
  assert.equal(await off.getByText(zh["overview.mapped"], { exact: true }).count(), 0);
  // The switch saves at once.
  await off.getByRole("switch").click();
  await off.getByText(zh["phase.mapped"], { exact: true }).waitFor();
});

browserTest("the add wizard and the editor take the page's place; the focus goes along and comes back", async (t) => {
  const page = await open(t);
  const add = button(page, "rules.new");
  await openAddWizard(page);
  await focused(page.getByRole("heading", { name: zh["wizard.title"], exact: true }));
  assert.equal(await button(page, "overview.disable").count(), 0, "the status card is out of the way");
  await button(page, "common.cancel").click();
  await focused(add);

  await openBlankRule(page);
  const heading = page.getByRole("heading", { name: zh["rules.newTitle"], exact: true });
  await focused(heading);
  assert.equal(await button(page, "rules.delete").count(), 0, "nothing to delete yet");
  await page.getByLabel(zh["rule.name"], { exact: true }).fill("Web Server");
  // Leaving unsaved work asks; a no keeps it.
  page.once("dialog", (d) => d.dismiss());
  await button(page, "rules.back").click();
  await heading.waitFor();
  page.once("dialog", (d) => d.accept());
  await button(page, "rules.back").click();
  await focused(add);

  // Back from a saved rule: its card stands out until the focus moves on.
  await openRuleEditor(page, "Plex");
  await button(page, "rules.back").click();
  const plex = card(page, "Plex");
  await focused(plex);
  assert.match(await plex.getAttribute("class"), /ring-2/);
  await add.focus();
  assert.doesNotMatch(await plex.getAttribute("class"), /ring-2/);
});

browserTest("another page that opens a rule asks before it replaces unsaved edits", async (t) => {
  const page = await open(t);
  await openRuleEditor(page, "Plex");
  const name = page.getByLabel(zh["rule.name"], { exact: true }).first();
  await name.fill("Plex 2");
  const create = async (answer) => {
    await clickTab(page, zh["tab.apps"]);
    page.once("dialog", (d) => d[answer]());
    await page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first().getByRole("button", { name: zh["apps.createRule"], exact: true }).click();
    await page.getByRole("tab", { name: zh["tab.overview"], exact: true, selected: true }).waitFor();
  };
  await create("dismiss");
  assert.equal(await name.inputValue(), "Plex 2");
  await create("accept");
  await page.getByRole("heading", { name: zh["rules.newTitle"], exact: true }).waitFor();
  assert.equal(await name.inputValue(), "qBittorrent");
});

browserTest("a rule is deleted in its editor after a question; open details follow a new ID and go with the rule", async (t) => {
  const uploads = [];
  const page = await open(t, { onUpload: (_name, text) => uploads.push(text) });
  const saved = () => JSON.parse(uploads.findLast((u) => u.includes('"config"'))).config.rules.map((r) => r.id);
  for (const name of ["qBittorrent", "游戏主机"]) await button(card(page, name), "common.details").click();
  await openRuleEditor(page, "游戏主机");
  await unfold(page, zh["common.advanced"]);
  await page.getByLabel(zh["rule.id"], { exact: true }).fill("console");
  await button(page, "common.save").click();
  await page.getByText(zh["save.cleanHint"], { exact: true }).waitFor();
  assert.deepEqual(saved(), ["qb", "plex", "console"]);
  await button(page, "rules.back").click();
  await page.getByRole("region", { name: tr("run.title", { name: "游戏主机" }) }).waitFor();

  await openRuleEditor(page, "游戏主机");
  await button(page, "rules.delete").click();
  const dialog = page.getByRole("alertdialog", { name: tr("rules.deleteConfirm", { name: "游戏主机" }) });
  await dialog.getByText(zh["rules.deleteConfirmDesc"], { exact: true }).waitFor();
  await button(dialog, "common.cancel").click();
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(saved(), ["qb", "plex", "console"], "nothing deleted yet");
  await button(page, "rules.delete").click();
  await button(dialog, "common.delete").click();
  await focused(button(page, "rules.new"));
  assert.deepEqual(saved(), ["qb", "plex"]);
  assert.equal(await card(page, "游戏主机").count(), 0);
  await page.getByRole("region", { name: tr("run.title", { name: "qBittorrent" }) }).waitFor();
});

browserTest("a rule the router refuses to enable opens in the editor with the problem by its field", async (t) => {
  const page = await open(t);
  // Off, a rule may share a port; on, it may not.
  await openRuleEditor(page, "游戏主机");
  await choose(page, zh["rule.proto"], "TCP");
  await unfold(page, zh["common.advanced"]);
  await page.getByLabel(zh["rule.localPort"], { exact: true }).fill("41001");
  await button(page, "common.save").click();
  await page.getByText(zh["save.cleanHint"], { exact: true }).waitFor();
  await button(page, "rules.back").click();
  await card(page, "游戏主机").getByRole("switch").click();
  await page.getByRole("heading", { name: tr("rules.editTitle", { name: "游戏主机" }), exact: true }).waitFor();
  // The router port is an advanced setting: refused, it is in sight all the same.
  const port = page.getByLabel(zh["rule.localPort"], { exact: true });
  assert.equal(await port.getAttribute("aria-invalid"), "true");
  await page.getByText(zh["issue.duplicate_port"], { exact: true }).first().waitFor();
  assert.equal(await page.getByRole("switch", { name: zh["rule.enabled"], exact: true }).isChecked(), true);
});

// ---- The rule editor -----------------------------------------------------------

const way = (page, mode) => page.getByRole("radio", { name: zh[`dnat.mode.${mode}`], exact: true });
const field = (page, key) => page.getByLabel(zh[key], { exact: true });

browserTest("a blank rule is on and forwards to a port on a device; only a save says what is missing", async (t) => {
  const uploads = [];
  const page = await open(t, { onUpload: (_name, text) => uploads.push(text) });
  await openBlankRule(page);
  assert.deepEqual(
    await page.getByRole("heading", { level: 2 }).allTextContents(),
    ["rules.newTitle", "rule.basic", "rule.actions", "common.notifications"].map((k) => zh[k]),
  );
  assert.equal(await page.getByRole("switch", { name: zh["rule.enabled"], exact: true }).isChecked(), true);
  assert.equal(await way(page, "fixed").isChecked(), true);
  assert.equal(await page.getByRole("alert").count(), 0, "an empty box is no mistake yet");
  await button(page, "common.save").click();
  await focused(field(page, "rule.dnatHost"));
  assert.equal(await field(page, "rule.dnatPort").getAttribute("aria-invalid"), "true");

  await field(page, "rule.dnatHost").fill("192.168.77.40");
  await field(page, "rule.dnatPort").fill("8080x");
  await page.getByText(tr("field.wholeRange", { min: 1, max: 65535 }), { exact: true }).waitFor();
  await field(page, "rule.dnatPort").fill("8080");
  await button(page, "common.save").click();
  await page.getByText(zh["save.cleanHint"], { exact: true }).waitFor();
  const saved = JSON.parse(uploads.findLast((u) => u.includes('"config"'))).config.rules.at(-1);
  assert.deepEqual([saved.enabled, saved.dnat], [true, { mode: "fixed", host: "192.168.77.40", port: 8080 }]);
});

browserTest("the way of forwarding is one of three sentences; a step that needs another one offers it", async (t) => {
  const page = await open(t);
  await clickTab(page, zh["tab.apps"]);
  await page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first().getByRole("button", { name: zh["apps.createRule"], exact: true }).click();
  assert.equal(await way(page, "follow").isChecked(), true);
  await page.getByText(zh["rule.dnatPortFollow"], { exact: true }).waitFor();
  // Nothing to forward to: the device goes away. A click on the sentence is enough.
  await page.getByText(zh["rule.dnat.noneDesc"], { exact: true }).click();
  assert.equal(await way(page, "none").isChecked(), true);
  assert.equal(await field(page, "rule.dnatHost").count(), 0);
  // The arrow keys go through the choices, and the device is still there.
  await way(page, "none").press("ArrowUp");
  await way(page, "follow").press("ArrowUp");
  assert.equal(await way(page, "fixed").isChecked(), true);
  assert.equal(await field(page, "rule.dnatHost").inputValue(), "192.168.77.10");

  await field(page, "rule.dnatPort").fill("41005");
  await button(page, "common.save").click();
  const ways = page.getByRole("radiogroup", { name: zh["rule.dnat"], exact: true });
  await focused(ways);
  assert.equal(await ways.getAttribute("aria-invalid"), "true");
  const step = stepRow(page, "qBittorrent");
  await button(step, "common.edit").click();
  await button(step, "step.app.dnatApply").click();
  assert.equal(await way(page, "follow").isChecked(), true);
  await button(page, "common.save").click();
  await page.getByText(zh["save.cleanHint"], { exact: true }).waitFor();
});

browserTest("steps sit under the moment they run at, which says what it is for", async (t) => {
  const page = await open(t);
  await openRuleEditor(page, "qBittorrent");
  const moment = (stage) => page.getByRole("heading", { name: zh[`stage.${stage}`], exact: true });
  await moment("sync").waitFor();
  await page.getByText(zh["stage.syncDesc"], { exact: true }).waitFor();
  assert.equal(await moment("publish").count(), 0);
  const step = stepRow(page, "更新 qB 监听端口");
  await button(step, "common.edit").click();
  await choose(page, zh["step.stage"], zh["stage.publish"]);
  await moment("publish").waitFor();
  await page.getByText(zh["stage.publishDesc"], { exact: true }).waitFor();
  assert.equal(await moment("sync").count(), 0);
  await button(step, "common.delete").click();
  await page.getByText(zh["rule.noActions"], { exact: true }).waitFor();
});

browserTest("the advanced settings stay open for a box without a number in range and open for a refused field", async (t) => {
  const page = await open(t);
  await openRuleEditor(page, "Plex");
  const port = field(page, "rule.localPort");
  assert.equal(await port.count(), 0, "folded at first");
  await unfold(page, zh["common.advanced"]);
  const fold = page.getByRole("button", { name: `${zh["common.collapse"]} ${zh["common.advanced"]}`, exact: true });
  await port.fill("41x");
  assert.equal(await fold.isDisabled(), true);
  await port.fill("41009");
  await fold.click();
  await port.waitFor({ state: "detached" });
  await unfold(page, zh["common.advanced"]);
  assert.equal(await port.inputValue(), "41009");
  // The port of another rule: the save is refused, and the folded field comes into sight with the focus.
  await port.fill("41001");
  await fold.click();
  await button(page, "common.save").click();
  await focused(port);
  assert.equal(await fold.isDisabled(), true);
});

// ---- The conclusion ----------------------------------------------------------

/** What the status card says: its sentence, the header's state, and each problem's title. */
async function conclusion(page, key, vars, header, problems = []) {
  await page.getByRole("status").getByText(tr(key, vars), { exact: true }).waitFor();
  await page.locator("header").getByText(zh[`state.${header}`], { exact: true }).waitFor();
  for (const text of problems) await page.getByText(text, { exact: true }).first().waitFor();
}
const todo = (code, name) => (name ? name + zh["punct.colon"] : "") + tr(`overview.todo.${code}`, { port: 41002 });

for (const [name, options, key, vars, header, problems] of [
  ["all is well", {}, "ok", { n: 2 }, "running"],
  ["a rule is down and another rule comes first", { warning: true }, "attention", { n: 2 }, "warning", [todo("down", "Plex"), todo("fwWarnings")]],
  ["a forward is caught by another rule", { shadowed: true }, "attention", { n: 2 }, "warning", [todo("fw"), todo("dnat", "qBittorrent")]],
  ["the plugin is off", { enabled: false, running: false }, "disabled", {}, "disabled"],
  ["the service is down", { running: false }, "stopped", {}, "error"],
  ["a new install without rules", { fresh: true }, "empty", {}, "running"],
  ["the service is starting", { statusPatch: { phase: "starting" } }, "starting", {}, "running"],
  ["a rule waits for its address", { statusPatch: { rules: { plex: { phase: "starting", current: null } } } }, "connecting", { n: 1 }, "running"],
  [
    "the state cannot be saved and the clock is off",
    { statusPatch: { clock: false, persist: { ok: false, message: "写入 state.json 失败", held: 2 } } },
    "attention", { n: 2 }, "warning", [todo("persist"), todo("clock"), tr("overview.persistHeld", { n: 2 }), "写入 state.json 失败"],
  ],
]) {
  browserTest(`the home page says so when ${name}`, async (t) => {
    const page = await open(t, options);
    await conclusion(page, `overview.home.${key}`, vars, header, problems);
  });
}

browserTest("each problem leads to where it is solved", async (t) => {
  const rules = { qb: { phase: "error", error: "接口 ppp0 没有地址", current: null }, plex: { phase: "conflict", conflict: "external", current: null } };
  const page = await open(t, { statusPatch: { rules, fw: { forward_dnat: false } } });
  const item = (text) => page.getByRole("listitem").filter({ hasText: text });
  await item(todo("forward")).getByRole("button", { name: zh["jump.diagnostics"], exact: true }).click();
  await page.getByRole("tab", { name: zh["tab.diagnostics"], exact: true, selected: true }).waitFor();
  await clickTab(page, zh["tab.overview"]);
  // The details hold the service's own words and take the focus.
  await button(item(todo("error", "qBittorrent")), "overview.todo.record").click();
  await focused(page.getByRole("heading", { name: tr("run.title", { name: "qBittorrent" }), exact: true }));
  await page.getByRole("region", { name: tr("run.title", { name: "qBittorrent" }) }).getByText("接口 ppp0 没有地址", { exact: true }).waitFor();
  await button(item(todo("conflict", "Plex")), "overview.todo.edit").click();
  await page.getByRole("heading", { name: tr("rules.editTitle", { name: "Plex" }), exact: true }).waitFor();
  await page.getByLabel(zh["rule.localPort"], { exact: true }).waitFor();
});

browserTest("the service details open on a problem of the plugin and stay closed once closed", async (t) => {
  const page = await open(t, { shadowed: true });
  const toggle = (key) => page.getByRole("button", { name: `${zh[key]} ${zh["overview.details"]}`, exact: true });
  await toggle("common.collapse").click();
  await toggle("common.expand").waitFor();
  // The next status still has the problem: the choice holds.
  const next = page.waitForResponse((r) => r.url().includes("ratatoskr") && r.url().includes("status"));
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await next;
  await page.waitForTimeout(200);
  assert.equal(await toggle("common.expand").count(), 1);
});

browserTest("off, enabling is the main button; disabling asks first", async (t) => {
  const page = await open(t, { enabled: false, running: false });
  const main = page.getByRole("main");
  const dialog = page.getByRole("alertdialog", { name: zh["overview.disableConfirm"] });
  assert.equal(await button(main, "overview.disable").count(), 0);
  await button(main, "overview.enable").click();
  await conclusion(page, "overview.home.ok", { n: 2 }, "running");
  await button(main, "overview.disable").click();
  await button(dialog, "common.cancel").click();
  await dialog.waitFor({ state: "detached" });
  await conclusion(page, "overview.home.ok", { n: 2 }, "running");
  await button(main, "overview.disable").click();
  await button(dialog, "overview.disable").click();
  await conclusion(page, "overview.home.disabled", {}, "disabled");
});

browserTest("a service left running can be stopped again after its message is closed", async (t) => {
  const page = await open(t, { toggleFail: "stop_failed" });
  const main = page.getByRole("main");
  await button(main, "overview.disable").click();
  await button(page.getByRole("alertdialog"), "overview.disable").click();
  await conclusion(page, "overview.home.lingering", {}, "warning");
  await button(main.getByRole("alert"), "common.close").click();
  await button(main, "overview.enable").waitFor();
  await button(main, "overview.disable").click();
  await page.getByRole("alertdialog", { name: zh["overview.disableConfirm"] }).waitFor();
});

// ---- Layout ------------------------------------------------------------------

/** Everything the home page can complain about at once. */
const TROUBLE = {
  clock: false,
  fw: {
    ok: false, message: "转发被拦截：路由器上有别的规则先接走了 ppp0 上 tcp 41001 的连接", forward_dnat: false,
    warnings: ["-A PREROUTING -s 10.0.0.0/8 -i ppp0 -p tcp -m tcp --dport 41002 -j DNAT --to-destination 192.168.77.99:32400"],
  },
  persist: { ok: false, message: "写入 /koolshare/configs/ratatoskr/state.json 失败：设备上没有空间", degraded: "第 1 行不是 JSON", quarantine_failed: true, held: 3 },
  rules: {
    qb: { phase: "conflict", conflict: "external", current: null, error: "端口 41001 已被其他程序占用", busy: true },
    plex: { target_ok: false, keepalive: "www.example.com:80：请求超时", quorum: { need: 1, servers: 1, warning: "开了「核对公网地址」，但只有 1 台 STUN 服务器，所以收到一个结果就采用" } },
  },
};

for (const lang of ["zh-CN", "en"]) {
  const L = lang === "en" ? en : zh;
  for (const colorScheme of ["light", "dark"]) {
    browserTest(`the home page fits hosts of 754, 420, 360 and 320 px in every state (${lang}, ${colorScheme})`, async (t) => {
      const states = [
        ["trouble", { longData: true, statusPatch: TROUBLE }, "attention"],
        ["off", { enabled: false, running: false }, "disabled"],
        ["down", { running: false }, "stopped"],
        ["new", { fresh: true }, "empty"],
      ];
      await Promise.all(states.map(async ([name, options, code]) => {
        const { browser, url } = await openPreview(t, { lang, mode: colorScheme, ...options });
        for (const width of [754, 420, 360, 320]) {
          const page = await browser.newPage({ viewport: { width: width === 754 ? 1000 : width, height: 900 }, colorScheme, reducedMotion: "reduce" });
          page.setDefaultTimeout(8000);
          await page.goto(url);
          await ready(page);
          await page.evaluate((w) => (document.getElementById("ratatoskr-app").style.width = `${w}px`), width);
          await page.getByRole("status").getByText(L[`overview.home.${code}`].split("{n}")[0]).waitFor();
          if (name === "trouble") {
            for (const details of await page.getByRole("button", { name: L["common.details"], exact: true }).all()) await details.click();
          }
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${name} ${width}px`);
          if (name === "new") {
            await page.getByRole("button", { name: L["wizard.title"], exact: true }).click();
            await page.getByRole("heading", { name: L["wizard.title"], exact: true }).waitFor();
            assert.deepEqual(await page.evaluate(layoutProblems), [], `add wizard ${width}px`);
            await page.getByRole("button", { name: L["wizard.blank"], exact: true }).click();
            await page.getByRole("heading", { name: L["rules.newTitle"], exact: true }).waitFor();
            assert.deepEqual(await page.evaluate(layoutProblems), [], `new rule ${width}px`);
            // Refused: every message shows by its field.
            await page.getByRole("button", { name: L["common.save"], exact: true }).click();
            await page.locator('[aria-invalid="true"]').first().waitFor();
            assert.deepEqual(await page.evaluate(layoutProblems), [], `refused rule ${width}px`);
          }
          await page.close();
        }
      }));
    });
  }
}
