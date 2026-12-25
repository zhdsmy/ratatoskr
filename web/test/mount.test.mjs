import assert from "node:assert/strict";
import { readdir, readFile, stat } from "node:fs/promises";
import { test } from "node:test";
// Every helper of the fixture, so a test can use one without touching this list.
import {
  browserTest,
  choose,
  CJK,
  clickTab,
  closeLucky,
  en,
  hits,
  layoutProblems,
  openAddWizard,
  openBlankRule,
  openLucky,
  openPreview,
  openRuleEditor,
  openRules,
  otherPage,
  ready,
  saveElsewhere,
  stepRow,
  stepSwitches,
  tr,
  trRe,
  unfold,
  until,
  zh,
} from "./fixture.mjs";

test("bundle stays inside the size budget", async () => {
  const dir = new URL("../dist/res/", import.meta.url);
  const files = await readdir(dir);
  const js = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.js$/.test(f));
  const css = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.css$/.test(f));
  assert.ok(js && css, "built assets exist");
  assert.ok((await stat(new URL(js, dir))).size <= 870_000, "JS <= 870000 bytes");
  assert.ok((await stat(new URL(css, dir))).size <= 160_000, "CSS <= 160000 bytes");
});

test("the build carries no flow diagram, motion or replay code", async () => {
  const dir = new URL("../dist/res/", import.meta.url);
  const files = (await readdir(dir)).filter((f) => /\.(js|css)$/.test(f));
  assert.ok(files.length >= 2, "built assets exist");
  const page = await readFile(new URL("../dist/Module_ratatoskr.asp", import.meta.url), "utf8");
  for (const [name, text] of [["Module_ratatoskr.asp", page], ...(await Promise.all(files.map(async (f) => [f, await readFile(new URL(f, dir), "utf8")])))]) {
    for (const gone of ["rt-particle", "rt-flow-x", "rt-flow-y", "ratatoskr.motion", "data-replay", "data-flow", "FlowDiagram", "StepDots"]) {
      assert.equal(text.includes(gone), false, `${name} contains ${gone}`);
    }
  }
});

browserTest("mounts in a shadow root with the header and status", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  const shadow = await page.evaluate(() => {
    const host = document.getElementById("ratatoskr-app");
    return {
      open: host?.shadowRoot?.mode,
      link: host?.shadowRoot?.querySelector("link[rel=stylesheet]")?.getAttribute("href") ?? "",
      overlays: !!host?.shadowRoot?.querySelector(".ratatoskr-overlays"),
    };
  });
  assert.equal(shadow.open, "open");
  assert.match(shadow.link, /ratatoskr-app\.[0-9a-f]{20}\.css$/);
  assert.equal(shadow.overlays, true);
  await page.getByRole("heading", { name: "Ratatoskr", level: 1 }).waitFor();
  await page.getByText("运行中", { exact: true }).first().waitFor();
  await page.getByText("203.0.113.45:41006").first().waitFor();
  const height = await page.locator("#ratatoskr-ui-lang").evaluate((el) => el.getBoundingClientRect().height);
  assert.ok(Math.abs(height - 32) <= 1, `header select is ${height}px high`);
});

browserTest("switching to English persists through the ui target and leaks no CJK", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await choose(page, "语言", "English");
  await page.getByRole("tab", { name: "Overview", exact: true }).waitFor();
  await ready(page); // the ui target has finished
  await page.reload();
  await ready(page);
  await page.getByRole("tab", { name: "Overview", exact: true }).waitFor();

  // User data (rule, channel and action names) and backend text keep their language.
  const userData = ["游戏主机", "Bark 手机", "更新 qB 监听端口", "发布到 Gist", "同步到 NAS", "同步 Plex 公开端口", "已发送", "完成"];
  for (const tab of ["Overview", "Apps", "Notifications", "Settings", "Diagnostics"]) {
    await clickTab(page, tab);
    await page.waitForTimeout(100);
    const text = await page.evaluate(() => {
      const main = document.getElementById("ratatoskr-app").shadowRoot.querySelector("main").cloneNode(true);
      main.querySelectorAll("[data-raw-value], [hidden]").forEach((n) => n.remove());
      main.querySelectorAll("option").forEach((n) => n.remove());
      return main.textContent;
    });
    let rest = text.replace("简体中文", "");
    for (const s of userData) rest = rest.split(s).join("");
    assert.doesNotMatch(rest, CJK, `${tab}: ${rest.match(new RegExp(`.{0,30}${CJK.source}.{0,30}`, "u"))?.[0]}`);
  }
});

browserTest("rule editor shows issues next to fields and saves a new rule", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await openBlankRule(page);
  await page.getByLabel(zh["rule.name"], { exact: true }).fill("Web Server");
  // The ID sits in the folded advanced settings.
  assert.equal(await page.getByLabel(zh["rule.id"], { exact: true }).count(), 0);
  await unfold(page, zh["common.advanced"]);
  assert.equal(await page.getByLabel(zh["rule.id"], { exact: true }).inputValue(), "web-server");
  const host = page.getByLabel(zh["rule.dnatHost"], { exact: true });
  await host.fill("192.168.1.300");
  const save = page.getByRole("button", { name: zh["common.save"], exact: true });
  await save.click();
  await page.getByText(zh["issue.invalid_lan_ip"], { exact: false }).first().waitFor();
  await page.getByRole("alert").filter({ hasText: trRe("save.failed", {}, false) }).first().waitFor();

  await host.fill("192.168.77.40");
  await page.getByLabel(zh["rule.dnatPort"], { exact: true }).fill("41004");
  await save.click();
  await page.getByText(zh["save.done"], { exact: false }).first().waitFor();
  await page.getByRole("button", { name: zh["rules.back"], exact: true }).click();
  await page.getByRole("list").getByText("Web Server", { exact: true }).waitFor();
});

browserTest("saved secrets show a placeholder and clear adds them to the clear list", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  await page.getByRole("button", { name: "编辑" }).first().click();
  const key = page.getByLabel("设备密钥", { exact: true });
  assert.equal(await key.getAttribute("type"), "password");
  assert.equal(await key.getAttribute("placeholder"), "已保存，留空则不变");
  assert.equal(await key.inputValue(), "");
  assert.equal(await key.getAttribute("data-1p-ignore"), "true");

  await page.getByRole("button", { name: "清除 设备密钥", exact: true }).click();
  assert.equal(await key.getAttribute("placeholder"), "保存后清除");
  const row = page.getByRole("listitem").filter({ hasText: "Bark 手机" });
  await row.getByRole("button", { name: "保存", exact: true }).click();
  // Bark needs a key, so the backend rejects the cleared value next to the field.
  await page.getByText("必填", { exact: true }).first().waitFor();
  const body = requests.find((b) => b.includes('"clear"')) ?? "";
  assert.match(body, /"clear":\["channels\/bark\/key"\]/);
  assert.doesNotMatch(body, /preview-bark-key/);
  // The rule's secret header row is sent blank and named as kept (ui-rpc §4).
  assert.deepEqual(JSON.parse(body).keep, ["rules/qb/steps/qb-port/headers/Cookie"]);
});

browserTest("async targets go through running and show their result", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.diagnostics"]);
  // Hold the call on its way to the router: the running state lasts until the
  // test has seen it, however soon the result is there.
  const gate = Promise.withResolvers();
  await page.route("**/_api/", async (route) => {
    if (route.request().postData()?.includes(":doctor:")) await gate.promise;
    await route.continue();
  });
  await page.getByRole("button", { name: "运行检查" }).click();
  await page.getByText("正在检查…", { exact: true }).waitFor();
  gate.resolve();
  await page.getByText("路由器自带的端口转发", { exact: true }).waitFor();
  await page.getByText("警告", { exact: true }).first().waitFor();
});

browserTest("a new install offers to add the first rule", async (t) => {
  const { page, url } = await openPreview(t, { fresh: true, enabled: false, running: false });
  await page.goto(url);
  await ready(page);
  await openRules(page);
  await page.getByRole("button", { name: zh["wizard.title"], exact: true }).click();
  await page.getByRole("heading", { name: zh["wizard.title"], exact: true }).waitFor();
  // Every tab renders without rules, connections or channels.
  for (const key of Object.keys(zh).filter((k) => k.startsWith("tab."))) await clickTab(page, zh[key]);
});

browserTest("an expired login shows a banner", async (t) => {
  const { page, url } = await openPreview(t, { loginExpires: true });
  await page.goto(url);
  await page.getByText(zh["err.login_expired"], { exact: false }).first().waitFor();
});

browserTest("Lucky import leaves scripts behind unless asked; a script for review is read on request", async (t) => {
  const requests = [];
  const runs = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text), onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await openLucky(page);
  // The import dialog belongs to another page: its text comes from the dictionary.
  await page.getByRole("tab", { name: zh["lucky.fromJson"], exact: true }).click();
  const scripts = page.getByRole("checkbox", { name: zh["lucky.scripts"], exact: true });
  assert.equal(await scripts.isChecked(), false, "scripts stay behind by default");
  await page.getByText(zh["lucky.scriptsDesc"], { exact: false }).first().waitFor();
  await page.getByLabel(zh["lucky.json"], { exact: true }).fill('{"stun": []}');
  await page.getByRole("button", { name: zh["lucky.run"], exact: true }).click();
  await page.getByText(tr("lucky.scriptsSkipped", { n: 1 }), { exact: true }).waitFor();
  assert.equal(JSON.parse(requests.find((b) => b.includes('"json"'))).include_scripts, false);

  await scripts.check();
  await page.getByLabel(zh["lucky.json"], { exact: true }).fill('{"stun": []}');
  await page.getByRole("button", { name: zh["lucky.run"], exact: true }).click();
  await page.getByText(tr("lucky.found", { n: 2 }), { exact: true }).waitFor();
  await page.getByText(tr("lucky.reviewTitle", { n: 1 }), { exact: true }).waitFor();

  // The second import is the newest rule.
  await closeLucky(page);
  await openRuleEditor(page, "NAS 网页（Lucky）", { last: true });
  const step = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 Lucky 回调脚本" }) });
  await step.getByText("待确认", { exact: true }).waitFor();
  // A step waiting for review never runs, not even once by hand.
  assert.equal(await step.getByRole("button", { name: "执行一次", exact: true }).isDisabled(), true);
  await step.getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByText("这个脚本从 Lucky 导入，还没有确认").waitFor();
  // The load left the script out; confirming waits until it was read.
  const confirm = page.getByRole("button", { name: "确认并启用", exact: true });
  assert.equal(await confirm.isDisabled(), true);
  assert.equal(await page.getByText("preview-hook-token", { exact: false }).count(), 0);
  await page.getByRole("button", { name: "查看脚本内容", exact: true }).click();
  await page.getByText("preview-hook-token", { exact: false }).waitFor();
  await confirm.click();
  await step.getByText("待确认", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await page.getByRole("switch", { name: "启用步骤 Lucky 回调脚本" }).isChecked(), true);
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText(zh["save.done"], { exact: true }).first().waitFor();
  // The page sends the script blank: the backend keeps the text it holds.
  const save = JSON.parse(requests.findLast((b) => b.includes('"config"')));
  const sent = save.config.rules.find((r) => r.id === "lucky-nas-2").steps.find((a) => a.id === "lucky-script");
  assert.deepEqual([sent.script, sent.review, sent.enabled], ["", false, true]);
  assert.doesNotMatch(requests.join("\n"), /preview-hook-token/);
  // Approved, the script stays off the page: its status shows, its text only on request.
  await page.getByText(/^已保存的脚本：\d+ 字节$/).first().waitFor();
  await page.getByText("已确认", { exact: true }).first().waitFor();
  assert.equal(await page.getByText("preview-hook-token", { exact: false }).count(), 0);
  const box = step.locator("textarea").first();
  const show = page.getByRole("button", { name: "查看脚本内容", exact: true });
  await box.fill("echo draft");
  await show.click();
  await step.locator("pre").filter({ hasText: "preview-hook-token" }).waitFor();
  assert.equal(await box.inputValue(), "echo draft");
  await step.getByRole("button", { name: "收起", exact: true }).click();
  await step.getByRole("button", { name: "编辑", exact: true }).click();
  assert.equal(await box.inputValue(), "echo draft");
  const gate = Promise.withResolvers();
  const seen = Promise.withResolvers();
  await page.route("**/_api/", async (route) => {
    if (route.request().postData()?.includes(":inspect_step:")) {
      seen.resolve();
      await gate.promise;
    }
    await route.continue();
  });
  await show.click();
  await seen.promise;
  await box.fill("echo edited");
  const response = page.waitForResponse((r) => r.url().includes("_temp/ratatoskr_rpc_") && r.status() === 200);
  gate.resolve();
  await response;
  await page.getByRole("switch", { name: "启用此规则" }).click();
  const visible = await box.inputValue();
  assert.equal(visible, "echo edited");
  await step.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("button", { name: "保存并执行", exact: true }).click();
  await step.getByText("完成（退出码 0）", { exact: true }).waitFor({ timeout: 15000 });
  const written = JSON.parse(requests.findLast((b) => b.includes('"config"')));
  assert.equal(written.config.rules.find((r) => r.id === "lucky-nas-2").steps[0].script, visible);
  assert.deepEqual(runs, ["test_step"]);
});

browserTest("a save queued behind another is refused, not sent with the newer version", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  // Hold the first save on its way to the router.
  let release;
  const held = new Promise((resolve) => (release = resolve));
  let paused;
  const pausing = new Promise((resolve) => (paused = resolve));
  let first = true;
  await page.route("**/_api/", async (route) => {
    if (first && (route.request().postData() ?? "").includes(":save:")) {
      first = false;
      paused();
      await held;
    }
    await route.continue();
  });
  await clickTab(page, zh["tab.channels"]);
  await page.getByLabel("中断多久后通知", { exact: true }).fill("10");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await pausing;

  // Another card saves while the first save is out: it edited the old version.
  await clickTab(page, zh["tab.settings"]);
  await page.getByRole("switch", { name: "核对公网地址", exact: true }).click();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  release();
  await page.getByText(zh["save.superseded"], { exact: true }).waitFor();
  // Its draft stays, and nothing was sent for it.
  assert.equal(await page.getByRole("switch", { name: "核对公网地址", exact: true }).isChecked(), false);
  const saves = requests.filter((b) => b.includes('"config"')).map((b) => JSON.parse(b));
  assert.equal(saves.length, 1);
  assert.match(saves[0].base_version, /^\d+-[0-9a-f]{16}$/);
  await clickTab(page, zh["tab.channels"]);
  assert.equal(await page.getByLabel("中断多久后通知", { exact: true }).inputValue(), "10");
  page.once("dialog", (d) => d.accept());
  await page.reload();
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  assert.equal(await page.getByLabel("中断多久后通知", { exact: true }).inputValue(), "10", "the threshold is not reverted to 5");
  await clickTab(page, zh["tab.settings"]);
  assert.equal(await page.getByRole("switch", { name: "核对公网地址", exact: true }).isChecked(), true);
});

browserTest("a renamed connection shows its check after saving", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.apps"]);
  await page.getByRole("listitem").filter({ hasText: "Download Station" }).first().getByRole("button", { name: "编辑", exact: true }).click();
  // The row that holds the open editor.
  const editing = () => page.getByRole("listitem").filter({ has: page.getByLabel("名称", { exact: true }) });
  await editing().getByLabel("名称", { exact: true }).fill("群晖下载");
  await editing().getByRole("button", { name: "检查连接", exact: true }).last().click();
  await page.getByRole("button", { name: "保存并检查", exact: true }).click();
  await page.getByRole("listitem").filter({ hasText: "群晖下载" }).first().getByText("核对下面的公钥指纹", { exact: false }).waitFor();
});

browserTest("a renamed channel shows its test after saving; the confirmation sits above the toasts", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  // The toast of this save is still up: the next confirm must sit above it.
  await page.getByLabel("中断多久后通知", { exact: true }).fill("10");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: true }).first().waitFor();
  await page.getByRole("listitem").filter({ hasText: "Bark 手机" }).getByRole("button", { name: "编辑", exact: true }).click();
  // The row that holds the open editor.
  const editing = () => page.getByRole("listitem").filter({ has: page.getByLabel("名称", { exact: true }) });
  await editing().getByLabel("名称", { exact: true }).fill("Bark 平板");
  await editing().getByRole("button", { name: "发送测试", exact: true }).click();
  const confirm = page.getByRole("button", { name: zh["rule.saveAndTest"], exact: true });
  await confirm.waitFor();
  await page.waitForTimeout(250);
  assert.equal(await page.getByText("已保存并应用", { exact: true }).count() > 0, true, "a toast is still shown");
  assert.equal(await hits(confirm), true, "the confirm button is on top at its centre");
  await confirm.click();
  await page.getByRole("listitem").filter({ hasText: "Bark 平板" }).getByText("Bark 已接受", { exact: true }).waitFor();
});

browserTest("a step folds its advanced settings; the toggle names its section", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  const step = stepRow(page, "更新 qB 监听端口");
  await step.getByRole("button", { name: zh["common.edit"], exact: true }).click();
  const retries = step.getByLabel(zh["step.retries"], { exact: true });
  assert.equal(await retries.count(), 0, "folded at first");
  await unfold(step, zh["step.advanced"]);
  await retries.waitFor();
  const toggle = step.getByRole("button", { name: `${zh["common.collapse"]} ${zh["step.advanced"]}`, exact: true });
  assert.equal(await toggle.getAttribute("aria-expanded"), "true");
  assert.equal(await toggle.textContent(), zh["common.collapse"]);
  await toggle.click();
  await retries.waitFor({ state: "detached" });
});

browserTest("a refused save focuses the field that is wrong", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  await page.getByLabel("名称", { exact: true }).first().fill("名".repeat(66));
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.waitForFunction(() => {
    const el = document.getElementById("ratatoskr-app").shadowRoot.activeElement;
    return el?.tagName === "INPUT" && el.getAttribute("aria-invalid") === "true" && [...el.value].length === 66;
  });
});

browserTest("running a step with unsaved changes asks, saves, waits for the mapping and runs it", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  await unfold(page, zh["common.advanced"]);
  await page.getByLabel(zh["rule.keepaliveInterval"], { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText("执行一次「更新 qB 监听端口」？", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存并执行", exact: true }).click();
  // The new keepalive restarts the session: the step runs once it has a mapping.
  await action.getByText("HTTP 200", { exact: true }).waitFor({ timeout: 15_000 });
  await page.getByText(zh["save.cleanHint"], { exact: true }).waitFor();
});

browserTest("a new local port is announced before saving and its public port reported after", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  const hint = page.getByText(trRe("restart.hint", {}, false));
  assert.equal(await hint.count(), 0, "no hint without a session change");
  await unfold(page, zh["common.advanced"]);
  await page.getByLabel(zh["rule.localPort"], { exact: true }).fill("41011");
  await hint.waitFor();
  assert.match(await hint.textContent(), trRe("restart.hint", { rules: "qBittorrent" }, false));
  await page.getByRole("button", { name: "保存", exact: true }).click();
  const addr = /203\.0\.113\.\d+:\d+/;
  await page.getByText(trRe("restart.changed", { name: "qBittorrent", old: addr, addr }, false)).waitFor({ timeout: 10000 });
  assert.equal(await hint.count(), 0, "saved");
});

browserTest("a channel sends a test notification", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  const row = page.getByRole("listitem").filter({ hasText: "Bark 手机" });
  await row.getByRole("button", { name: "发送测试", exact: true }).click();
  await row.getByText("Bark 已接受", { exact: true }).waitFor();
});

browserTest("global notifications save the delay and restore a template", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  await page.getByLabel("中断多久后通知", { exact: true }).fill("10");
  await unfold(page, "自定义通知内容");
  await page.getByRole("tab", { name: "同步失败", exact: true }).click();
  const title = page.getByLabel("标题", { exact: true });
  assert.equal(await title.getAttribute("placeholder"), "{{name}} 同步失败");
  assert.match(await page.getByLabel("正文", { exact: true }).inputValue(), /请检查 NAS/);
  await page.getByRole("button", { name: "恢复默认", exact: true }).click();
  assert.equal(await page.getByLabel("正文", { exact: true }).inputValue(), "");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: false }).first().waitFor();
  const body = JSON.parse(requests.find((b) => b.includes('"config"')) ?? "{}");
  assert.equal(body.config.notify.down_after, 600);
  assert.deepEqual(body.config.notify.templates.failure, { title: "", body: "" });
});

browserTest("checking a connection marks the guide steps and trusts a key", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.apps"]);
  const ds = page.getByRole("listitem").filter({ hasText: "Download Station" }).first();
  await ds.getByText("已暂停", { exact: true }).waitFor();
  await ds.getByRole("button", { name: "检查连接", exact: true }).click();
  await ds.getByText("核对下面的公钥指纹", { exact: false }).waitFor();
  await ds.getByText("未通过", { exact: true }).first().waitFor();
  await ds.getByText("能做什么：管理整台 NAS", { exact: false }).waitFor();
  await ds.getByRole("button", { name: "信任这台 NAS", exact: true }).click();
  await ds.getByText("是信任过的那台 NAS", { exact: false }).waitFor();
  const saved = JSON.parse(requests.find((b) => b.includes('"config"')) ?? "{}");
  assert.match(saved.config.apps.find((a) => a.id === "ds").fingerprint, /^[0-9a-f]{64}$/);
  assert.doesNotMatch(requests.join("\n"), /preview-ds-pass/);

  const plex = page.getByRole("listitem").filter({ hasText: "http://192.168.77.20:32400" }).first();
  await plex.getByRole("button", { name: "检查连接", exact: true }).click();
  await plex.getByText("没有登录权限（HTTP 401）", { exact: false }).waitFor();
  await plex.getByText("192.168.77.1/255.255.255.255", { exact: false }).waitFor();
});

browserTest("a connection creates a prefilled rule", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.apps"]);
  const qb = page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first();
  await qb.getByRole("button", { name: "创建规则", exact: true }).click();
  // From here on the rule editor: its text comes from the dictionary.
  await page.getByRole("heading", { name: zh["rules.newTitle"] }).waitFor();
  assert.equal(await page.getByLabel(zh["rule.name"], { exact: true }).inputValue(), "qBittorrent");
  assert.equal(await page.getByLabel(zh["rule.dnatHost"], { exact: true }).inputValue(), "192.168.77.10");
  // The app step sits in the list of steps; an unsaved rule cannot run it yet.
  await page.getByText(zh["rule.actions"], { exact: true }).waitFor();
  await stepSwitches(page).first().waitFor();
  await page.getByRole("button", { name: zh["common.save"], exact: true }).click();
  await page.getByText(zh["save.done"], { exact: false }).first().waitFor();
});

browserTest("the sync history opens from the editor and folds in the list; the focus follows", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  const title = tr("run.title", { name: "qBittorrent" });
  const focused = (text) => page.waitForFunction((x) => document.getElementById("ratatoskr-app").shadowRoot.activeElement?.textContent === x, text);
  await openRuleEditor(page, "qBittorrent");
  await page.getByRole("button", { name: zh["rule.showRecord"], exact: true }).click();
  await page.getByRole("heading", { name: title, exact: true }).waitFor();
  await focused(title);

  const row = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: tr("rules.enableN", { name: "qBittorrent" }) }) });
  const trigger = row.getByRole("button", { name: zh["common.details"], exact: true });
  assert.equal(await trigger.getAttribute("aria-expanded"), "true");
  const panel = page.getByRole("region", { name: title });
  assert.equal(await panel.getAttribute("id"), await trigger.getAttribute("aria-controls"));
  await panel.getByText("203.0.113.45:41006", { exact: true }).first().waitFor();
  await panel.getByText(zh["overview.lastSync"], { exact: true }).waitFor();
  // Every record has exactly one DNAT step; follow mode names its target.
  await panel.getByText("192.168.77.10:41006", { exact: true }).first().waitFor();

  // Older records are read only on request.
  const older = panel.getByRole("button", { name: zh["run.older"], exact: true });
  assert.equal(await older.getAttribute("aria-expanded"), "false");
  await older.click();
  await panel.getByText(zh["run.noOlder"], { exact: true }).waitFor();

  await trigger.click();
  await panel.waitFor({ state: "detached" });
  assert.equal(await trigger.getAttribute("aria-expanded"), "false");
  await focused(zh["common.details"]);
});

browserTest("a failed stop says what did not happen and offers a retry", async (t) => {
  const { page, url } = await openPreview(t, { toggleFail: "stop_failed" });
  await page.goto(url);
  await ready(page);
  await page.getByRole("button", { name: "停用", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "停用", exact: true }).click();
  const banner = page.getByRole("alert").filter({ hasText: zh["toggle.disableFailed"] });
  await banner.getByText(zh["toggle.stop_failed"], { exact: true }).waitFor();
  await banner.getByRole("button", { name: "重试", exact: true }).waitFor();
});

browserTest("a save against a config changed elsewhere is refused and offers a reload", async (t) => {
  const { context, page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  // Another tab saves first.
  const other = await context.newPage();
  await other.goto(url);
  await ready(other);
  await clickTab(other, zh["tab.channels"]);
  await other.getByLabel("中断多久后通知", { exact: true }).fill("10");
  await other.getByRole("button", { name: "保存", exact: true }).click();
  await other.getByText("已保存并应用", { exact: false }).first().waitFor();
  await other.close();

  await clickTab(page, zh["tab.channels"]);
  await page.getByLabel("中断多久后通知", { exact: true }).fill("20");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("配置已在别处修改", { exact: true }).waitFor();
  // Reloading drops the unsaved draft, so the page asks first; the form then shows the saved value.
  page.once("dialog", (d) => d.accept());
  await page.getByRole("button", { name: "重新载入配置", exact: true }).first().click();
  await page.getByText("配置已在别处修改", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await page.getByLabel("中断多久后通知", { exact: true }).inputValue(), "10");
});

browserTest("during an install, writes fail with a clear reason", async (t) => {
  const { page, url } = await openPreview(t, { maintenance: true });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  await page.getByLabel("中断多久后通知", { exact: true }).fill("10");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("正在安装或卸载，请稍后再试", { exact: true }).first().waitFor();
});

// D10: the old motion preference is neither read nor needed.
for (const [label, init] of [
  ["a stored motion preference", () => {
    localStorage.setItem("ratatoskr.motion", "off");
    const seen = [];
    for (const m of ["getItem", "setItem", "removeItem", "clear", "key"]) {
      const orig = Storage.prototype[m];
      Storage.prototype[m] = function (...args) {
        seen.push(m);
        return orig.apply(this, args);
      };
    }
    window.__storageCalls = seen;
  }],
  ["blocked storage", () => {
    for (const name of ["localStorage", "sessionStorage"]) {
      Object.defineProperty(window, name, {
        get() {
          throw new DOMException("blocked", "SecurityError");
        },
      });
    }
  }],
]) {
  browserTest(`the page works the same with ${label}`, async (t) => {
    const { page, url } = await openPreview(t);
    await page.addInitScript(init);
    await page.goto(url);
    await ready(page);
    await page.getByText("203.0.113.45:41006").first().waitFor();
    await openRules(page);
    const row = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: tr("rules.enableN", { name: "qBittorrent" }) }) });
    await row.getByRole("button", { name: zh["common.details"], exact: true }).click();
    await page.getByRole("heading", { name: tr("run.title", { name: "qBittorrent" }), exact: true }).waitFor();
    const left = await page.evaluate(() => {
      const root = document.getElementById("ratatoskr-app").shadowRoot;
      return root.querySelectorAll("[data-flow], [data-replay], .rt-particle").length;
    });
    assert.equal(left, 0);
    if (label === "a stored motion preference") {
      assert.deepEqual(await page.evaluate(() => window.__storageCalls), [], "the page never touches storage");
      assert.equal(await page.evaluate(() => localStorage.getItem("ratatoskr.motion")), "off");
    }
  });
}

// D9: nothing overflows the plugin's area, and no address or port is cut.
for (const lang of ["zh-CN", "en"]) {
  const L = lang === "en" ? en : zh;
  for (const colorScheme of ["light", "dark"]) {
    browserTest(`long data fits hosts of 754, 420, 360 and 320 px (${lang}, ${colorScheme})`, async (t) => {
      const { browser, url } = await openPreview(t, { lang, longData: true, warning: true });
      for (const width of [754, 420, 360, 320]) {
        // 754 px is the plugin's area in the 1000 px firmware page.
        const context = await browser.newContext({ viewport: { width: width === 754 ? 1000 : width, height: 900 }, colorScheme, reducedMotion: "reduce" });
        try {
          const page = await context.newPage();
          const errors = [];
          page.on("pageerror", (e) => errors.push(e.message));
          await page.goto(url);
          await ready(page);
          await page.evaluate((w) => {
            document.getElementById("ratatoskr-app").style.width = `${w}px`;
          }, width);
          const at = `${width}px`;
          // The warning opened the service details by itself.
          await page.getByText("203.0.113.45:41006").first().waitFor();
          await page.getByRole("button", { name: L["overview.fwApply"], exact: true }).waitFor();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} overview`);
          for (const button of await page.getByRole("button", { name: L["common.details"], exact: true }).all()) await button.click();
          await page.getByRole("heading", { name: L["run.title"].replace("{name}", "Plex"), exact: true }).waitFor();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} rule details`);
          const edit = page.getByRole("button", { name: L["common.edit"], exact: true });
          await edit.first().click();
          await page.getByRole("heading", { name: L["rule.basic"], exact: true }).waitFor();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} rule editor`);
          // Every step open, and everything folded in them and in the rule.
          const folded = page.getByRole("button", { name: new RegExp(`^${L["common.expand"]} `) });
          while (await edit.count()) await edit.first().click();
          while (await folded.count()) await folded.first().click();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} rule editor, all open`);
          assert.deepEqual(errors, [], `${at} page errors`);
        } finally {
          await context.close();
        }
      }
    });
  }
}

browserTest("a step run confirmed before another page saved does not run", async (t) => {
  const runs = [];
  const { page, context, origin, url } = await openPreview(t, { onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText("执行一次「更新 qB 监听端口」？", { exact: true }).waitFor();
  // The confirmation stays open while another tab saves.
  await saveElsewhere(await otherPage(t, context, origin), url);
  await page.getByRole("alertdialog").getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText(zh["test.conflict"], { exact: true }).first().waitFor();
  await page.getByText(zh["test.conflictDesc"], { exact: true }).first().waitFor();
  assert.deepEqual(runs, []);
  // The reloaded copy asks again and then runs.
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "执行一次", exact: true }).click();
  await action.getByText("HTTP 200", { exact: true }).waitFor();
  assert.deepEqual(runs, ["test_step"]);
});

browserTest("a step saved and waiting for its mapping does not run once another page saved", async (t) => {
  const runs = [];
  const { page, context, origin, url } = await openPreview(t, { onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  // Hold the step run on its way to the router.
  let release;
  const held = new Promise((resolve) => (release = resolve));
  let paused;
  const pausing = new Promise((resolve) => (paused = resolve));
  await page.route("**/_api/", async (route) => {
    if ((route.request().postData() ?? "").includes(":test_step:")) {
      paused();
      await held;
    }
    await route.continue();
  });
  await openRuleEditor(page, "qBittorrent");
  await unfold(page, zh["common.advanced"]);
  await page.getByLabel(zh["rule.keepaliveInterval"], { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("button", { name: "保存并执行", exact: true }).click();
  await pausing;
  // The run names the version its own save returned; another tab saves first.
  await saveElsewhere(await otherPage(t, context, origin), url);
  release();
  await page.getByText(zh["test.conflict"], { exact: true }).first().waitFor();
  assert.deepEqual(runs, []);
});

browserTest("a Webhook test confirmed before another page saved does not send", async (t) => {
  const runs = [];
  const { page, context, origin, url } = await openPreview(t, { webhook: true, onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  await page.getByRole("listitem").filter({ hasText: "Webhook" }).first().getByRole("button", { name: "发送测试", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByText("Webhook 的请求内容里没有 {{is_test}}", { exact: false }).waitFor();
  await saveElsewhere(await otherPage(t, context, origin), url);
  await dialog.getByRole("button", { name: "发送测试", exact: true }).click();
  await page.getByText("没有执行：配置已在别处修改", { exact: true }).first().waitFor();
  assert.deepEqual(runs, []);
});

browserTest("a Webhook test warns before sending; cancel sends nothing", async (t) => {
  const runs = [];
  const { page, url } = await openPreview(t, { webhook: true, onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  const dialog = page.getByRole("alertdialog");
  const warning = dialog.getByText("Webhook 的请求内容里没有 {{is_test}}", { exact: false });

  // A notify step that reaches the Webhook.
  await openRuleEditor(page, "qBittorrent");
  const step = stepRow(page, zh["steptitle.notify"]);
  await step.getByRole("button", { name: zh["rule.sendTest"], exact: true }).click();
  await warning.waitFor();
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(runs, []);
  await step.getByRole("button", { name: zh["rule.sendTest"], exact: true }).click();
  await warning.waitFor();
  await dialog.getByRole("button", { name: zh["rule.sendTest"], exact: true }).click();
  await step.getByText(zh["reason.sent"], { exact: false }).first().waitFor();
  assert.deepEqual(runs, ["test_step"]);

  // The channel's own test.
  await clickTab(page, zh["tab.channels"]);
  const row = page.getByRole("listitem").filter({ hasText: "Webhook" }).first();
  await row.getByRole("button", { name: "发送测试", exact: true }).click();
  await warning.waitFor();
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(runs, ["test_step"]);
  await row.getByRole("button", { name: "发送测试", exact: true }).click();
  await dialog.getByRole("button", { name: "发送测试", exact: true }).click();
  await row.getByText("HTTP 200", { exact: true }).waitFor();
  assert.deepEqual(runs, ["test_step", "test_channel"]);
});

for (const body of ["", "   ", "\n\t", "{{is_test}}", "custom"]) {
  browserTest(`Webhook channel, step and save/test use the same marker rule for ${JSON.stringify(body)}`, async (t) => {
    const runs = [];
    const { page, url } = await openPreview(t, { webhook: body, onRun: (target) => runs.push(target) });
    await page.goto(url);
    await ready(page);
    const dialog = page.getByRole("alertdialog");
    const warning = dialog.getByText("Webhook 的请求内容里没有 {{is_test}}", { exact: false });
    const cancel = async () => {
      await dialog.waitFor();
      assert.equal(await warning.count(), Number(body === "custom"));
      await dialog.getByRole("button", { name: "取消", exact: true }).click();
      await dialog.waitFor({ state: "detached" });
    };
    await clickTab(page, zh["tab.channels"]);
    const row = page.getByRole("listitem").filter({ hasText: "Webhook" }).first();
    await row.getByRole("button", { name: "发送测试", exact: true }).click();
    if (body === "custom") await cancel();
    else await row.getByText("HTTP 200", { exact: true }).waitFor();
    await openRuleEditor(page, "qBittorrent");
    const step = stepRow(page, zh["steptitle.notify"]);
    const test = step.getByRole("button", { name: zh["rule.sendTest"], exact: true });
    await test.click();
    if (body === "custom") await cancel();
    else await step.getByText(zh["reason.sent"], { exact: false }).first().waitFor();
    await page.getByLabel(zh["rule.name"], { exact: true }).first().fill("draft");
    await test.click();
    await cancel();
    assert.deepEqual(runs, body === "custom" ? [] : ["test_channel", "test_step"]);
  });
}

browserTest("re-applying the forwarding rules waits until the daemon answers again", async (t) => {
  const posts = [];
  const { page, url } = await openPreview(t);
  page.on("request", (r) => r.url().endsWith("/_api/") && posts.push(r.postData() ?? ""));
  await page.goto(url);
  await ready(page);
  await unfold(page, zh["overview.details"]);
  const apply = page.getByRole("button", { name: zh["overview.fwApply"], exact: true });
  await until(() => apply.isEnabled(), "a live status enables it");
  // The status target stops answering.
  await page.route("**/_api/", (route) => ((route.request().postData() ?? "").includes(":status:") ? route.abort() : route.continue()));
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await page.getByText(zh["status.lost"], { exact: true }).waitFor();
  assert.equal(await apply.isDisabled(), true);
  await apply.click({ force: true });
  assert.equal(posts.filter((b) => b.includes(":fw_apply:")).length, 0);
  // It answers again: the button comes back.
  await page.unroute("**/_api/");
  await page.getByRole("button", { name: "重试", exact: true }).click();
  await page.getByText(zh["status.lost"], { exact: true }).waitFor({ state: "detached" });
  await until(() => apply.isEnabled(), "it is enabled again");
  await apply.click();
  await until(() => posts.some((b) => b.includes(":fw_apply:")), "fw_apply is sent");
});

browserTest("a step the daemon has not loaded yet runs once it has, without a new confirmation", async (t) => {
  const runs = [];
  const posts = [];
  const { page, url } = await openPreview(t, { staleTests: 1, onRun: (target) => runs.push(target) });
  page.on("request", (r) => r.url().endsWith("/_api/") && posts.push(r.postData() ?? ""));
  await page.goto(url);
  await ready(page);
  await openRuleEditor(page, "qBittorrent");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "执行一次", exact: true }).click();
  await action.getByText("HTTP 200", { exact: true }).waitFor();
  assert.deepEqual(runs, ["test_step"]);
  assert.equal(posts.filter((b) => b.includes(":test_step:")).length, 2, "asked twice");
});
