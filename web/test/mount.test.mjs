import assert from "node:assert/strict";
import { readdir, readFile, stat } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";
import { choose, clickTab, openPreview, ready } from "./fixture.mjs";

const CJK = /[㐀-鿿　-〿＀-￯]/u;
// Headless runs use chromium_headless_shell; probe by launching it once.
const hasBrowser = await chromium.launch().then(
  (b) => b.close().then(() => true),
  () => false,
);
const browserTest = (name, fn) => test(name, { skip: hasBrowser ? false : "no local Playwright Chromium" }, fn);

/** The element at the centre of `locator` is the locator's element or inside it (shadow root hit test). */
function hits(locator) {
  return locator.evaluate((el) => {
    const r = el.getBoundingClientRect();
    const hit = el.getRootNode().elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    return hit !== null && (hit === el || el.contains(hit));
  });
}

/** A second tab on the same preview, with its own check for external requests. */
async function otherPage(t, context, origin) {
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

/** Saves another notification delay from `page`: a newer config version. */
async function saveElsewhere(page, url) {
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
  await page.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("12");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: true }).first().waitFor();
}

/** Waits until `fn` is true. */
async function until(fn, what, ms = 8000) {
  const end = Date.now() + ms;
  while (!(await fn())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

test("bundle stays inside the size budget", async () => {
  const dir = new URL("../dist/res/", import.meta.url);
  const files = await readdir(dir);
  const js = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.js$/.test(f));
  const css = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.css$/.test(f));
  assert.ok(js && css, "built assets exist");
  assert.ok((await stat(new URL(js, dir))).size <= 850_000, "JS <= 850000 bytes");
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
  for (const tab of ["Overview", "Rules", "Apps", "Notifications", "Settings", "Diagnostics"]) {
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
  await clickTab(page, "规则");
  await page.getByRole("button", { name: "新建规则" }).click();
  await page.getByLabel("名称", { exact: true }).fill("Web Server");
  // The ID sits in the folded Advanced section.
  assert.equal(await page.getByLabel("ID", { exact: true }).count(), 0);
  await page.getByRole("button", { name: "展开", exact: true }).click();
  assert.equal(await page.getByLabel("ID", { exact: true }).inputValue(), "web-server");
  await choose(page, "转发方式", "转发到固定端口");
  await page.getByLabel("局域网主机", { exact: true }).fill("192.168.1.300");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("需要局域网 IPv4 地址", { exact: false }).first().waitFor();
  await page.getByRole("alert").filter({ hasText: "未保存" }).first().waitFor();

  await page.getByLabel("局域网主机", { exact: true }).fill("192.168.77.40");
  await page.getByLabel("目标端口", { exact: true }).fill("41004");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: false }).first().waitFor();
  await page.getByRole("button", { name: "返回列表" }).click();
  await page.getByRole("list").getByText("Web Server", { exact: true }).waitFor();
});

browserTest("saved secrets show a placeholder and clear adds them to the clear list", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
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
  await clickTab(page, "诊断");
  await page.getByRole("button", { name: "运行检查" }).click();
  await page.getByText("固件端口转发", { exact: true }).waitFor();
  await page.getByText("警告", { exact: true }).first().waitFor();
});

browserTest("an expired login shows a banner", async (t) => {
  const { page, url } = await openPreview(t, { loginExpires: true });
  await page.goto(url);
  await page.getByText("登录已过期", { exact: false }).first().waitFor();
});

browserTest("Lucky import leaves scripts behind unless asked; a script for review is read on request", async (t) => {
  const requests = [];
  const runs = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text), onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("button", { name: "从 Lucky 导入" }).click();
  await page.getByRole("tab", { name: "粘贴导出的 JSON", exact: true }).click();
  const scripts = page.getByRole("checkbox", { name: "同时导入回调脚本", exact: true });
  assert.equal(await scripts.isChecked(), false, "scripts stay behind by default");
  await page.getByText("可能含有令牌或密码", { exact: false }).first().waitFor();
  await page.getByLabel("导出的 JSON", { exact: true }).fill('{"stun": []}');
  await page.getByRole("button", { name: "导入", exact: true }).click();
  await page.getByText("1 条规则的回调脚本没有导入", { exact: true }).waitFor();
  assert.equal(JSON.parse(requests.find((b) => b.includes('"json"'))).include_scripts, false);

  await scripts.check();
  await page.getByLabel("导出的 JSON", { exact: true }).fill('{"stun": []}');
  await page.getByRole("button", { name: "导入", exact: true }).click();
  await page.getByText("读到 2 条规则。", { exact: true }).waitFor();
  await page.getByText("1 个脚本步骤待确认", { exact: true }).waitFor();

  // The second import is the newest rule.
  const row = page.getByRole("listitem").filter({ hasText: "NAS 网页（Lucky）" }).last();
  await row.getByRole("button", { name: "编辑", exact: true }).click();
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
  await page.getByText("已保存并应用", { exact: true }).first().waitFor();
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
  await clickTab(page, "通知");
  await page.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("10");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await pausing;

  // Another card saves while the first save is out: it edited the old version.
  await clickTab(page, "设置");
  await page.getByRole("switch", { name: "多服务器校验", exact: true }).click();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  release();
  await page.getByText("这次没有保存：配置在排队期间已更新", { exact: true }).waitFor();
  // Its draft stays, and nothing was sent for it.
  assert.equal(await page.getByRole("switch", { name: "多服务器校验", exact: true }).isChecked(), false);
  const saves = requests.filter((b) => b.includes('"config"')).map((b) => JSON.parse(b));
  assert.equal(saves.length, 1);
  assert.match(saves[0].base_version, /^\d+-[0-9a-f]{16}$/);
  await clickTab(page, "通知");
  assert.equal(await page.getByLabel("中断多久后通知（分钟）", { exact: true }).inputValue(), "10");
  page.once("dialog", (d) => d.accept());
  await page.reload();
  await ready(page);
  await clickTab(page, "通知");
  assert.equal(await page.getByLabel("中断多久后通知（分钟）", { exact: true }).inputValue(), "10", "the threshold is not reverted to 5");
  await clickTab(page, "设置");
  assert.equal(await page.getByRole("switch", { name: "多服务器校验", exact: true }).isChecked(), true);
});

browserTest("a renamed connection and channel show their check and test after saving", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "应用");
  await page.getByRole("listitem").filter({ hasText: "Download Station" }).first().getByRole("button", { name: "编辑", exact: true }).click();
  // The row that holds the open editor.
  const editing = () => page.getByRole("listitem").filter({ has: page.getByLabel("名称", { exact: true }) });
  await editing().getByLabel("名称", { exact: true }).fill("群晖下载");
  await editing().getByRole("button", { name: "检查连接", exact: true }).last().click();
  await page.getByRole("button", { name: "保存并检查", exact: true }).click();
  await page.getByRole("listitem").filter({ hasText: "群晖下载" }).first().getByText("证书不受信任", { exact: false }).first().waitFor();

  // The toasts of this save are still up: the next confirm must sit above them.
  await page.getByText("已保存并应用", { exact: true }).first().waitFor();
  await clickTab(page, "通知");
  await page.getByRole("listitem").filter({ hasText: "Bark 手机" }).getByRole("button", { name: "编辑", exact: true }).click();
  await editing().getByLabel("名称", { exact: true }).fill("Bark 平板");
  await editing().getByRole("button", { name: "发送测试", exact: true }).click();
  const confirm = page.getByRole("button", { name: "保存并测试", exact: true });
  await confirm.waitFor();
  await page.waitForTimeout(250);
  assert.equal(await page.getByText("已保存并应用", { exact: true }).count() > 0, true, "a toast is still shown");
  assert.equal(await hits(confirm), true, "the confirm button is on top at its centre");
  await confirm.click();
  await page.getByRole("listitem").filter({ hasText: "Bark 平板" }).getByText("Bark 已接受", { exact: true }).waitFor();
});

browserTest("a refused save focuses the field that is wrong", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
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
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByRole("button", { name: "展开", exact: true }).click();
  await page.getByLabel("保活间隔（秒）", { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText("执行一次「更新 qB 监听端口」？", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存并执行", exact: true }).click();
  // The new keepalive restarts the session: the step runs once it has a mapping.
  await action.getByText("HTTP 200", { exact: true }).waitFor({ timeout: 15_000 });
  await page.getByText("没有未保存的修改。", { exact: true }).waitFor();
});

browserTest("a new local port is announced before saving and its public port reported after", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  const hint = page.getByText("会重新建立 STUN 会话", { exact: false });
  assert.equal(await hint.count(), 0, "no hint without a session change");
  await page.getByLabel("本地端口", { exact: true }).fill("41011");
  await hint.waitFor();
  assert.match(await hint.textContent(), /^保存后，qBittorrent 会重新建立/);
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText(/^qBittorrent：公网地址 203\.0\.113\.\d+:\d+ → 203\.0\.113\.\d+:\d+/).waitFor({ timeout: 10000 });
  assert.equal(await hint.count(), 0, "saved");
});

browserTest("a channel sends a test notification", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
  const row = page.getByRole("listitem").filter({ hasText: "Bark 手机" });
  await row.getByRole("button", { name: "发送测试", exact: true }).click();
  await row.getByText("Bark 已接受", { exact: true }).waitFor();
});

browserTest("global notifications save the delay and restore a template", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
  await page.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("10");
  await page.getByRole("tab", { name: "联动失败", exact: true }).click();
  const title = page.getByLabel("标题", { exact: true });
  assert.equal(await title.getAttribute("placeholder"), "{{name}} 联动失败");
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
  await clickTab(page, "应用");
  const ds = page.getByRole("listitem").filter({ hasText: "Download Station" }).first();
  await ds.getByText("已暂停", { exact: true }).waitFor();
  await ds.getByRole("button", { name: "检查连接", exact: true }).click();
  await ds.getByText("证书不受信任", { exact: false }).waitFor();
  await ds.getByText("未通过", { exact: true }).first().waitFor();
  await ds.getByText("NAS 完整管理员", { exact: false }).waitFor();
  await ds.getByRole("button", { name: "信任此公钥", exact: true }).click();
  await ds.getByText("公钥与保存的指纹一致", { exact: false }).waitFor();
  const saved = JSON.parse(requests.find((b) => b.includes('"config"')) ?? "{}");
  assert.match(saved.config.apps.find((a) => a.id === "ds").fingerprint, /^[0-9a-f]{64}$/);
  assert.doesNotMatch(requests.join("\n"), /preview-ds-pass/);

  const plex = page.getByRole("listitem").filter({ hasText: "http://192.168.77.20:32400" }).first();
  await plex.getByRole("button", { name: "检查连接", exact: true }).click();
  await plex.getByText("未授权（HTTP 401）", { exact: false }).waitFor();
  await plex.getByText("192.168.77.1/255.255.255.255", { exact: false }).waitFor();
});

browserTest("a connection creates a prefilled rule", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "应用");
  const qb = page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first();
  await qb.getByRole("button", { name: "创建规则", exact: true }).click();
  await page.getByRole("heading", { name: "新建规则" }).waitFor();
  assert.equal(await page.getByLabel("名称", { exact: true }).inputValue(), "qBittorrent");
  assert.equal(await page.getByLabel("局域网主机", { exact: true }).inputValue(), "192.168.77.10");
  // The app step sits under "地址变化后执行"; an unsaved rule cannot run it yet.
  await page.getByText("地址变化后执行", { exact: true }).waitFor();
  await page.getByRole("switch", { name: /^启用步骤 / }).first().waitFor();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: false }).first().waitFor();
});

browserTest("查看记录 opens the rule's run record and focuses its heading", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  const focused = () => page.evaluate(() => document.getElementById("ratatoskr-app").shadowRoot.activeElement?.textContent ?? "");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).first().getByRole("button", { name: "查看记录", exact: true }).click();
  await page.getByRole("tab", { name: "规则", exact: true, selected: true }).waitFor();
  const heading = page.getByRole("heading", { name: "qBittorrent 的执行记录", exact: true });
  await heading.waitFor();
  await page.waitForFunction(() => document.getElementById("ratatoskr-app").shadowRoot.activeElement?.textContent === "qBittorrent 的执行记录");

  const row = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用规则 qBittorrent" }) });
  const trigger = row.getByRole("button", { name: "执行记录", exact: true });
  assert.equal(await trigger.getAttribute("aria-expanded"), "true");
  const panel = page.getByRole("region", { name: "qBittorrent 的执行记录" });
  assert.equal(await panel.getAttribute("id"), await trigger.getAttribute("aria-controls"));
  await panel.getByText("203.0.113.45:41006", { exact: true }).first().waitFor();
  await panel.getByText("最近一次执行", { exact: true }).waitFor();
  // Every record has exactly one DNAT step; follow mode names its target.
  await panel.getByText("192.168.77.10:41006", { exact: true }).first().waitFor();

  // Older records are read only on request.
  const older = panel.getByRole("button", { name: "更早记录", exact: true });
  assert.equal(await older.getAttribute("aria-expanded"), "false");
  await older.click();
  await panel.getByText("没有更早的记录。", { exact: true }).waitFor();

  await trigger.click();
  await panel.waitFor({ state: "detached" });
  assert.equal(await trigger.getAttribute("aria-expanded"), "false");
  assert.equal(await focused(), "执行记录");
});

browserTest("a failed stop says what did not happen and offers a retry", async (t) => {
  const { page, url } = await openPreview(t, { toggleFail: "stop_failed" });
  await page.goto(url);
  await ready(page);
  await page.getByRole("button", { name: "停用", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "停用", exact: true }).click();
  const banner = page.getByRole("alert").filter({ hasText: "停用没有完成" });
  await banner.getByText("守护进程没有确认停止", { exact: true }).waitFor();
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
  await clickTab(other, "通知");
  await other.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("10");
  await other.getByRole("button", { name: "保存", exact: true }).click();
  await other.getByText("已保存并应用", { exact: false }).first().waitFor();
  await other.close();

  await clickTab(page, "通知");
  await page.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("20");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("配置已在别处修改", { exact: true }).waitFor();
  // Reloading drops the unsaved draft, so the page asks first; the form then shows the saved value.
  page.once("dialog", (d) => d.accept());
  await page.getByRole("button", { name: "重新载入配置", exact: true }).first().click();
  await page.getByText("配置已在别处修改", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await page.getByLabel("中断多久后通知（分钟）", { exact: true }).inputValue(), "10");
});

browserTest("during an install, writes fail with a clear reason", async (t) => {
  const { page, url } = await openPreview(t, { maintenance: true });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
  await page.getByLabel("中断多久后通知（分钟）", { exact: true }).fill("10");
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
    await clickTab(page, "规则");
    const row = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用规则 qBittorrent" }) });
    await row.getByRole("button", { name: "执行记录", exact: true }).click();
    await page.getByRole("heading", { name: "qBittorrent 的执行记录", exact: true }).waitFor();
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
function layoutProblems() {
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

for (const lang of ["zh-CN", "en"]) {
  const L = lang === "en"
    ? { rules: "Rules", record: "Run record", edit: "Edit", plex: "Run record of Plex" }
    : { rules: "规则", record: "执行记录", edit: "编辑", plex: "Plex 的执行记录" };
  browserTest(`long data fits hosts of 754, 420, 360 and 320 px (${lang})`, async (t) => {
    const { browser, url } = await openPreview(t, { lang, longData: true, warning: true });
    for (const colorScheme of ["light", "dark"]) {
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
          const at = `${lang} ${colorScheme} ${width}px`;
          await page.getByText("203.0.113.45:41006").first().waitFor();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} overview`);
          await clickTab(page, L.rules);
          for (const button of await page.getByRole("button", { name: L.record, exact: true }).all()) await button.click();
          await page.getByRole("heading", { name: L.plex, exact: true }).waitFor();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} run records`);
          await page.getByRole("button", { name: L.edit, exact: true }).first().click();
          await page.getByRole("button", { name: L.edit, exact: true }).first().click();
          assert.deepEqual(await page.evaluate(layoutProblems), [], `${at} rule editor`);
          assert.deepEqual(errors, [], `${at} page errors`);
        } finally {
          await context.close();
        }
      }
    }
  });
}

browserTest("a step run confirmed before another page saved does not run", async (t) => {
  const runs = [];
  const { page, context, origin, url } = await openPreview(t, { onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText("执行一次「更新 qB 监听端口」？", { exact: true }).waitFor();
  // The confirmation stays open while another tab saves.
  await saveElsewhere(await otherPage(t, context, origin), url);
  await page.getByRole("alertdialog").getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByText("没有执行：配置已在别处修改", { exact: true }).first().waitFor();
  await page.getByText("已载入最新配置，请核对后重新确认。", { exact: true }).first().waitFor();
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
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByRole("button", { name: "展开", exact: true }).click();
  await page.getByLabel("保活间隔（秒）", { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("button", { name: "保存并执行", exact: true }).click();
  await pausing;
  // The run names the version its own save returned; another tab saves first.
  await saveElsewhere(await otherPage(t, context, origin), url);
  release();
  await page.getByText("没有执行：配置已在别处修改", { exact: true }).first().waitFor();
  assert.deepEqual(runs, []);
});

browserTest("a Webhook test confirmed before another page saved does not send", async (t) => {
  const runs = [];
  const { page, context, origin, url } = await openPreview(t, { webhook: true, onRun: (target) => runs.push(target) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "通知");
  await page.getByRole("listitem").filter({ hasText: "Webhook" }).first().getByRole("button", { name: "发送测试", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByText("Webhook 的自定义正文没有用 {{is_test}}", { exact: false }).waitFor();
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
  const warning = dialog.getByText("Webhook 的自定义正文没有用 {{is_test}}", { exact: false });

  // A notify step that reaches the Webhook.
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  const step = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 通知" }) });
  await step.getByRole("button", { name: "发送测试", exact: true }).click();
  await warning.waitFor();
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(runs, []);
  await step.getByRole("button", { name: "发送测试", exact: true }).click();
  await warning.waitFor();
  await dialog.getByRole("button", { name: "发送测试", exact: true }).click();
  await step.getByText("所有渠道都已接受", { exact: false }).first().waitFor();
  assert.deepEqual(runs, ["test_step"]);

  // The channel's own test.
  await clickTab(page, "通知");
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
    const warning = dialog.getByText("Webhook 的自定义正文没有用 {{is_test}}", { exact: false });
    const cancel = async () => {
      await dialog.waitFor();
      assert.equal(await warning.count(), Number(body === "custom"));
      await dialog.getByRole("button", { name: "取消", exact: true }).click();
      await dialog.waitFor({ state: "detached" });
    };
    await clickTab(page, "通知");
    const row = page.getByRole("listitem").filter({ hasText: "Webhook" }).first();
    await row.getByRole("button", { name: "发送测试", exact: true }).click();
    if (body === "custom") await cancel();
    else await row.getByText("HTTP 200", { exact: true }).waitFor();
    await clickTab(page, "规则");
    await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
    const step = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 通知" }) });
    const test = step.getByRole("button", { name: "发送测试", exact: true });
    await test.click();
    if (body === "custom") await cancel();
    else await step.getByText("所有渠道都已接受", { exact: false }).first().waitFor();
    await page.getByLabel("名称", { exact: true }).first().fill("draft");
    await test.click();
    await cancel();
    assert.deepEqual(runs, body === "custom" ? [] : ["test_channel", "test_step"]);
  });
}

browserTest("re-applying DNAT waits until the daemon answers again", async (t) => {
  const posts = [];
  const { page, url } = await openPreview(t);
  page.on("request", (r) => r.url().endsWith("/_api/") && posts.push(r.postData() ?? ""));
  await page.goto(url);
  await ready(page);
  const apply = page.getByRole("button", { name: "重新应用", exact: true });
  await until(() => apply.isEnabled(), "a live status enables 重新应用");
  // The status target stops answering.
  await page.route("**/_api/", (route) => ((route.request().postData() ?? "").includes(":status:") ? route.abort() : route.continue()));
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await page.getByText("读不到最新状态", { exact: true }).waitFor();
  assert.equal(await apply.isDisabled(), true);
  await apply.click({ force: true });
  assert.equal(posts.filter((b) => b.includes(":fw_apply:")).length, 0);
  // It answers again: the button comes back.
  await page.unroute("**/_api/");
  await page.getByRole("button", { name: "重试", exact: true }).click();
  await page.getByText("读不到最新状态", { exact: true }).waitFor({ state: "detached" });
  await until(() => apply.isEnabled(), "重新应用 is enabled again");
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
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  const action = page.getByRole("listitem").filter({ has: page.getByRole("switch", { name: "启用步骤 更新 qB 监听端口" }) });
  await action.getByRole("button", { name: "执行一次", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "执行一次", exact: true }).click();
  await action.getByText("HTTP 200", { exact: true }).waitFor();
  assert.deepEqual(runs, ["test_step"]);
  assert.equal(posts.filter((b) => b.includes(":test_step:")).length, 2, "asked twice");
});
