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
  assert.ok((await stat(new URL(js, dir))).size <= 800_000, "JS <= 800000 bytes");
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
  const userData = ["游戏主机", "Bark 手机", "更新 qB 监听端口", "发布到 Gist", "同步到 NAS", "已发送", "完成"];
  for (const tab of ["Overview", "Rules", "Notifications", "Settings", "Diagnostics"]) {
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
  await page.getByRole("button", { name: "保存", exact: true }).click();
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
  const action = page.getByRole("listitem").filter({ hasText: "Lucky 回调脚本" });
  await action.getByText("待审阅", { exact: true }).waitFor();
  assert.equal(await action.getByRole("button", { name: "测试", exact: true }).isDisabled(), true);
  await action.getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByText("这个脚本从 Lucky 导入，尚未审阅").waitFor();
  await page.getByRole("button", { name: "确认并启用", exact: true }).click();
  await page.getByText("待审阅", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await page.getByRole("switch", { name: "启用动作 Lucky 回调脚本" }).isChecked(), true);
});

browserTest("testing an action with unsaved changes saves first", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, "规则");
  await page.getByRole("listitem").filter({ hasText: "qBittorrent" }).getByRole("button", { name: "编辑", exact: true }).click();
  await page.getByLabel("保活间隔（秒）", { exact: true }).fill("30");
  const action = page.getByRole("listitem").filter({ hasText: "更新 qB 监听端口" });
  await action.getByRole("button", { name: "测试", exact: true }).click();
  await page.getByText("先保存再测试", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存并测试", exact: true }).click();
  await page.getByText("HTTP 200", { exact: true }).first().waitFor();
  await page.getByText("没有未保存的修改。", { exact: true }).waitFor();
});
