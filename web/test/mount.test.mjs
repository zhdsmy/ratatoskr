import assert from "node:assert/strict";
import { readdir, stat } from "node:fs/promises";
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

test("bundle stays inside the size budget", async () => {
  const dir = new URL("../dist/res/", import.meta.url);
  const files = await readdir(dir);
  const js = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.js$/.test(f));
  const css = files.find((f) => /^ratatoskr-app\.[0-9a-f]{20}\.css$/.test(f));
  assert.ok(js && css, "built assets exist");
  assert.ok((await stat(new URL(js, dir))).size <= 850_000, "JS <= 850000 bytes");
  assert.ok((await stat(new URL(css, dir))).size <= 160_000, "CSS <= 160000 bytes");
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

browserTest("Lucky import adds a disabled rule whose script needs review", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("button", { name: "从 Lucky 导入" }).click();
  await page.getByRole("tab", { name: "粘贴导出的 JSON", exact: true }).click();
  await page.getByLabel("导出的 JSON", { exact: true }).fill('{"stun": []}');
  await page.getByRole("button", { name: "导入", exact: true }).click();
  await page.getByText("已导入 1 条规则", { exact: false }).first().waitFor();

  const row = page.getByRole("listitem").filter({ hasText: "NAS 网页（Lucky）" });
  await row.getByRole("button", { name: "编辑", exact: true }).click();
  const step = page.locator("li[data-step]").filter({ hasText: "Lucky 回调脚本" });
  await step.getByText("待确认", { exact: true }).waitFor();
  assert.equal(await step.getByRole("button", { name: "测试", exact: true }).isDisabled(), true);
  // The flow diagram shows the step in the publish stage, waiting for review.
  await page.getByRole("list", { name: "NAS 网页（Lucky） 的流程" }).getByText("待确认", { exact: true }).waitFor();
  await step.getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByText("这个脚本从 Lucky 导入，还没有确认").waitFor();
  await page.getByRole("button", { name: "确认并启用", exact: true }).click();
  await step.getByText("待确认", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await page.getByRole("switch", { name: "启用步骤 Lucky 回调脚本" }).isChecked(), true);
});

browserTest("testing a step with unsaved changes saves first", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByRole("button", { name: "展开", exact: true }).click();
  await page.getByLabel("保活间隔（秒）", { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ hasText: "更新 qB 监听端口" });
  await action.getByRole("button", { name: "测试", exact: true }).click();
  await page.getByText("先保存再测试", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存并测试", exact: true }).click();
  await page.getByText("HTTP 200", { exact: true }).first().waitFor();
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
  // The app step lands in the sync stage, before DNAT.
  await page.getByRole("heading", { name: "同步", exact: true }).waitFor();
  await page.locator("li[data-step]").filter({ hasText: "应用 · sync" }).waitFor();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText("已保存并应用", { exact: false }).first().waitFor();
});

browserTest("a new event replays once on the rules tab and stops on request", async (t) => {
  const { page, url } = await openPreview(t, { reducedMotion: "no-preference" });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  const row = page.getByRole("listitem").filter({ hasText: "qBittorrent" }).first();
  await row.getByRole("button", { name: "流程", exact: true }).click();
  // Waiting: only STUN → public address moves.
  assert.deepEqual(await row.locator("[data-flow]").evaluateAll((els) => els.map((e) => e.dataset.flow)), ["flow", "off", "off", "off"]);
  assert.equal(await row.locator(".rt-particle").count(), 1);
  const motion = row.getByRole("switch", { name: "动效" });
  await motion.click();
  assert.equal(await row.locator(".rt-particle").count(), 0);
  await motion.click();
  assert.equal(await row.locator(".rt-particle").count(), 1);
  // An older event only offers a replay.
  assert.equal(await row.locator("[data-replay]").count(), 0);
  await row.getByRole("button", { name: "回放", exact: true }).waitFor();

  await clickTab(page, "概览");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).first().getByRole("button", { name: "重新同步", exact: true }).click();
  await clickTab(page, "规则");
  // The status file is read every 5 seconds.
  await row.locator("[data-replay]").waitFor({ timeout: 12_000 });
  await row.getByText(/^回放 · .+ · 手动重新同步$/).waitFor();
  await row.getByText(/^第 [1-3]\/3 步$/).waitFor();
  await row.getByRole("button", { name: "停止", exact: true }).click();
  assert.equal(await row.locator("[data-replay]").count(), 0);
  await row.getByText(/^上次执行：手动重新同步 · /).waitFor();
});

browserTest("reduced motion keeps the flow still and replays only on request", async (t) => {
  // `warning`: the Plex rule's STUN session is down.
  const { page, url } = await openPreview(t, { warning: true });
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  const plex = page.getByRole("listitem").filter({ hasText: "Plex" }).first();
  await plex.getByRole("button", { name: "流程", exact: true }).click();
  // STUN is down: the particle waits at the public address, still.
  assert.equal(await plex.locator("[data-flow]").first().getAttribute("data-flow"), "held");
  const row = page.getByRole("listitem").filter({ hasText: "qBittorrent" }).first();
  await row.getByRole("button", { name: "流程", exact: true }).click();
  await row.getByText("系统已开启减少动态效果，流程图不动").waitFor();
  assert.equal(await row.locator(".rt-particle").count(), 0);
  await row.getByRole("button", { name: "回放", exact: true }).click();
  await row.getByText(/^第 [1-3]\/3 步$/).waitFor();
  assert.equal(await row.locator(".rt-particle").count(), 0);
  // The replay ends by itself and returns to the current state.
  await row.locator("[data-replay]").waitFor({ state: "detached" });
  await row.getByText(/^上次执行：获得映射 · /).waitFor();
});
