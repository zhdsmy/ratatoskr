// The add wizard, the first-run guide, the device picker, the apps and the diagnostics in a browser.
import assert from "node:assert/strict";
import {
  browserTest,
  choose,
  clickTab,
  en,
  layoutProblems,
  openPreview,
  openRuleEditor,
  ready,
  tr,
  unfold,
  until,
  zh,
} from "./fixture.mjs";

const DICTIONARY = { "zh-CN": zh, en };

/** Opens the preview's page. `requests` are the bodies it uploaded, as `{ target?, ...input }`. */
async function open(t, options = {}) {
  const requests = [];
  const preview = await openPreview(t, { ...options, onUpload: (_name, text) => requests.push(JSON.parse(text)) });
  await preview.page.goto(preview.url);
  await ready(preview.page);
  return { ...preview, requests };
}

/** The screen shown fits every width of the plugin's area, in both colour schemes. */
async function fits(page, what) {
  for (const colorScheme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme });
    for (const width of [754, 420, 360, 320]) {
      // 754 px is the plugin's area in the 1000 px firmware page.
      await page.setViewportSize({ width: width === 754 ? 1000 : width, height: 900 });
      await page.evaluate((w) => {
        document.getElementById("ratatoskr-app").style.width = `${w}px`;
      }, width);
      assert.deepEqual(await page.evaluate(layoutProblems), [], `${what} at ${width}px, ${colorScheme}`);
    }
  }
}

/** The card with the heading `title`. */
const card = (page, title) =>
  page.getByRole("heading", { name: title, exact: true }).locator("xpath=ancestor::*[contains(@class, 'rounded-xl')][1]");

/** The part of the network test's result that carries `verdict` ("yes", "no", "unknown"). */
const verdict = (page, name) =>
  page.getByRole("status").locator("div").filter({ has: page.getByText(zh[`net.${name}`], { exact: true }) });

browserTest("the network test gives a verdict per protocol and what to do next", async (t) => {
  const { page, requests } = await open(t, { nat: { tcp: "independent", udp: "dependent" } });
  await clickTab(page, zh["tab.diagnostics"]);
  await page.getByRole("button", { name: "开始检测", exact: true }).click();
  await page.getByText("正在检测 TCP…", { exact: true }).waitFor();
  await page.getByText("正在检测 UDP…", { exact: true }).waitFor();
  await verdict(page, "no").waitFor();
  assert.match(await verdict(page, "yes").innerText(), /可以穿透[^]*TCP[^]*手机流量/);
  assert.doesNotMatch(await verdict(page, "yes").innerText(), /UDP/);
  assert.match(await verdict(page, "no").innerText(), /不能穿透[^]*UDP[^]*对称型 NAT[^]*桥接/);
  assert.deepEqual(requests.filter((r) => "proto" in r), [{ proto: "tcp", port: 0 }, { proto: "udp", port: 0 }]);
});

browserTest("a network test without an answer says why and can run again", async (t) => {
  const { page } = await open(t, { nat: { tcp: "unknown", udp: "error" } });
  await clickTab(page, zh["tab.diagnostics"]);
  const start = page.getByRole("button", { name: "开始检测", exact: true });
  await start.click();
  await page.getByText("读不到外网接口（WAN）", { exact: true }).waitFor();
  assert.match(await verdict(page, "unknown").innerText(), /无法判断[^]*TCP[^]*UDP[^]*再检测一次/);
  assert.equal(await verdict(page, "yes").count(), 0);
  assert.equal(await verdict(page, "no").count(), 0);
  // The old result goes when the next test starts.
  await start.click();
  await page.getByText("正在检测 TCP…", { exact: true }).waitFor();
  assert.equal(await verdict(page, "unknown").count(), 0);
});

browserTest("one protocol and port can be tested; the details keep every finding", async (t) => {
  const { page, requests } = await open(t);
  await clickTab(page, zh["tab.diagnostics"]);
  assert.doesNotMatch(await card(page, "网络检测").innerText(), /NAT/, "no NAT before the details");
  await unfold(page, "检测选项和详情");
  await page.getByLabel("路由器端口", { exact: true }).fill("41005");
  await page.getByRole("button", { name: "只测这种协议", exact: true }).click();
  await verdict(page, "yes").waitFor();
  assert.deepEqual(requests.filter((r) => "proto" in r), [{ proto: "udp", port: 41005 }]);
  assert.doesNotMatch(await verdict(page, "yes").innerText(), /TCP/);
  for (const text of ["端口受限锥形（NAT3）", "203.0.113.45:41008", "访问不同服务器，公网地址不变", "只收联系过的地址和端口", "41005", "stun.example.net:3478"]) {
    await page.getByText(text, { exact: true }).first().waitFor();
  }
  await page.getByText("NAT3 端口受限锥形：公网地址不变，可用于穿透", { exact: true }).waitFor();
  // A full test replaces it with both protocols.
  await choose(page, zh["rule.proto"], "TCP");
  await page.getByRole("button", { name: "开始检测", exact: true }).click();
  await page.getByText("TCP 不检测", { exact: true }).waitFor();
  await page.getByRole("heading", { name: "UDP", exact: true }).waitFor();
});

browserTest("the environment check starts with the outcome, then the problems", async (t) => {
  const { page } = await open(t, { enabled: false, running: false, sshKey: false });
  await clickTab(page, zh["tab.diagnostics"]);
  await page.getByRole("button", { name: "运行检查", exact: true }).click();
  await page.getByText("3 项需要处理", { exact: true }).waitFor();
  // Errors first; what is fine stays folded.
  const items = page.getByRole("main").getByRole("listitem");
  assert.match((await items.allInnerTexts()).join("\n"), /^SSH 密钥[^]*错误[^]*后台服务[^]*警告[^]*路由器自带的端口转发[^]*警告/);
  assert.equal(await page.getByText("外网接口（WAN）", { exact: true }).count(), 0);
  await unfold(page, tr("diag.doctorFine", { n: 6 }));
  await page.getByText("外网接口（WAN）", { exact: true }).waitFor();
});

browserTest("an environment check without problems says so", async (t) => {
  const { page } = await open(t, { healthy: true });
  await clickTab(page, zh["tab.diagnostics"]);
  await page.getByRole("button", { name: "运行检查", exact: true }).click();
  await page.getByText("全部正常", { exact: true }).waitFor();
  assert.equal(await page.getByText(/需要处理/).count(), 0);
});

for (const [lang, L] of Object.entries(DICTIONARY)) {
  browserTest(`the diagnostics fit every width (${lang})`, async (t) => {
    const { page } = await open(t, { lang, sshKey: false, nat: { tcp: "dependent", udp: "unknown" } });
    await clickTab(page, L["tab.diagnostics"]);
    await fits(page, "diagnostics before a test");
    await page.getByRole("button", { name: L["diag.natRun"], exact: true }).click();
    await page.getByRole("button", { name: L["diag.doctorRun"], exact: true }).click();
    await page.getByText(L["net.unknown"], { exact: true }).waitFor();
    await page.getByText(L["diag.doctorBad"].replace("{n}", "2"), { exact: true }).waitFor();
    const expand = page.getByRole("button", { name: new RegExp(`^${L["common.expand"]} `) });
    while ((await expand.count()) > 0) await expand.first().click();
    await fits(page, "diagnostics with results");
  });
}

/** How often the page asked for `target` so far. */
function countCalls(page, target) {
  let n = 0;
  page.on("request", (r) => {
    if (r.method() === "POST" && (r.postData() ?? "").includes(`:${target}:`)) n += 1;
  });
  return () => n;
}

const picker = (page) => page.getByRole("combobox", { name: "选择设备", exact: true });

browserTest("a device is picked from the list, or its address typed", async (t) => {
  const { page } = await open(t);
  await openRuleEditor(page, "qBittorrent");
  const address = page.getByLabel(zh["rule.dnatHost"], { exact: true });
  assert.equal(await address.count(), 1, "the address alone carries the label");
  assert.equal(await address.inputValue(), "192.168.77.10");
  await page.getByRole("combobox", { name: "选择设备", exact: true }).getByText("NAS · 192.168.77.10", { exact: true }).waitFor();

  await picker(page).click();
  await page.getByRole("option").first().waitFor();
  assert.deepEqual(await page.getByRole("option").allInnerTexts(), [
    "NAS · 192.168.77.10",
    "客厅电视盒子 · 192.168.77.20",
    "游戏主机 · 192.168.77.40",
    "192.168.77.55",
    "书房打印机 · 192.168.77.30（离线）",
  ]);
  await page.getByRole("option", { name: "客厅电视盒子 · 192.168.77.20", exact: true }).click();
  assert.equal(await address.inputValue(), "192.168.77.20");

  // A typed address shows the name of its device; an unknown one is fine too.
  await address.fill(" 192.168.77.40 ");
  assert.equal(await address.inputValue(), "192.168.77.40");
  await picker(page).getByText("游戏主机 · 192.168.77.40", { exact: true }).waitFor();
  await address.fill("192.168.77.99");
  await picker(page).getByText("选择设备", { exact: true }).waitFor();
});

browserTest("the list of devices is read once; refresh reads it again", async (t) => {
  const lanHosts = [{ ip: "192.168.77.10", name: "NAS", online: true }];
  const { page } = await open(t, { lanHosts });
  const calls = countCalls(page, "lan_hosts");
  await openRuleEditor(page, "qBittorrent");
  await picker(page).getByText("NAS · 192.168.77.10", { exact: true }).waitFor();
  await page.getByRole("button", { name: zh["rules.back"], exact: true }).click();
  await openRuleEditor(page, "Plex");
  await picker(page).getByText("选择设备", { exact: true }).waitFor();
  assert.equal(calls(), 1, "the second editor uses the same list");

  lanHosts.push({ ip: "192.168.77.20", name: "媒体主机", online: true });
  await page.getByRole("button", { name: "刷新设备列表", exact: true }).click();
  await picker(page).getByText("媒体主机 · 192.168.77.20", { exact: true }).waitFor();
  assert.equal(calls(), 2);
});

browserTest("without devices the picker says what to do", async (t) => {
  const { page } = await open(t, { lanHosts: [] });
  await openRuleEditor(page, "qBittorrent");
  await page.getByText(/没有找到设备，直接填它的 IP.*网络地图 → 客户端/).waitFor();
  assert.equal(await picker(page).isDisabled(), true);
  const address = page.getByLabel(zh["rule.dnatHost"], { exact: true });
  await address.fill("192.168.77.11");
  assert.equal(await address.inputValue(), "192.168.77.11");
});

browserTest("without a device list the address is just typed", async (t) => {
  const { page } = await open(t, { lanHosts: null });
  const calls = countCalls(page, "lan_hosts");
  await openRuleEditor(page, "qBittorrent");
  await until(async () => calls() === 1 && (await picker(page).count()) === 0, "the picker steps back");
  assert.equal(await page.getByRole("button", { name: "刷新设备列表", exact: true }).count(), 0);
  // Quiet: no error, and the field works.
  assert.equal(await page.getByRole("alert").count(), 0);
  assert.equal(await page.getByText("未知的请求", { exact: false }).count(), 0);
  const address = page.getByLabel(zh["rule.dnatHost"], { exact: true });
  await address.fill("192.168.77.11");
  assert.equal(await address.inputValue(), "192.168.77.11");
});
