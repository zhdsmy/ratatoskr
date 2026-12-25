// The add wizard, the first-run guide, the device picker, the apps and the diagnostics in a browser.
import assert from "node:assert/strict";
import {
  browserTest,
  choose,
  clickTab,
  closeLucky,
  en,
  layoutProblems,
  openAddWizard,
  openLucky,
  openPreview,
  openRuleEditor,
  openRules,
  otherPage,
  ready,
  saveElsewhere,
  tr,
  unfold,
  until,
  zh,
} from "./fixture.mjs";

const DICTIONARY = { "zh-CN": zh, en };
// The device form calls its fields like the rule editor.
const DEVICE = zh["rule.dnatHost"];
const PORT = zh["rule.dnatPort"];

/** Opens the preview's page. `requests` are the bodies it uploaded, as `{ target?, ...input }`. */
async function open(t, options = {}) {
  const requests = [];
  const preview = await openPreview(t, { ...options, onUpload: (_name, text) => requests.push(JSON.parse(text)) });
  await preview.page.goto(preview.url);
  await ready(preview.page);
  return { ...preview, requests };
}

/** Switches the page to `lang`: the navigation helpers speak Chinese. */
async function speak(page, lang) {
  if (lang === "zh-CN") return;
  await page.locator("#ratatoskr-ui-lang").click();
  await page.getByRole("option", { name: "English", exact: true }).click();
  await page.getByRole("tab", { name: en["tab.apps"], exact: true }).waitFor();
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

/** Words a beginner must not meet before opening the details. */
const JARGON = /DNAT|STUN|\bNAT\b|FORWARD|PREROUTING|iptables|conntrack|守护进程|映射|会话|探测|对账|流程|保活|联动|渠道|局域网主机|本地端口|目标端口|监听端口/;

const button = (page, name) => page.getByRole("button", { name, exact: true });
/** A choice of the add wizard: a button that starts with `title`. */
const choice = (page, title) => page.getByRole("main").getByRole("button", { name: new RegExp(`^${title}`) });
/** A CSS-safe ID: React's contain colons. */
const CSS_ID = (id) => id.replace(/[^\w-]/g, "\\$&");
const picker = (page) => page.getByRole("combobox", { name: "选择设备", exact: true });
const focused = (locator) => locator.evaluate((el) => el.getRootNode().activeElement === el);
/** The configs the page submitted, oldest first. */
const saves = (requests) => requests.filter((r) => r.config).map((r) => r.config);
/** What the wizard decides about a rule. */
const facts = ({ name, enabled, proto, local_port, dnat, steps }) =>
  ({ name, enabled, proto, local_port, dnat, steps: steps.map((s) => s.app ?? s.type) });

browserTest("the network test gives a verdict per protocol and what to do next", async (t) => {
  const { page, requests } = await open(t, { nat: { tcp: "independent", udp: "dependent" } });
  await clickTab(page, zh["tab.diagnostics"]);
  // Hold the second call, the UDP one, on its way to the router: its running
  // state lasts until the test has seen it, however soon the result is there.
  const gate = Promise.withResolvers();
  let calls = 0;
  await page.route("**/_api/", async (route) => {
    if (route.request().postData()?.includes(":nat_check:") && ++calls === 2) await gate.promise;
    await route.continue();
  });
  await page.getByRole("button", { name: "开始检测", exact: true }).click();
  await page.getByText("正在检测 TCP…", { exact: true }).waitFor();
  await page.getByText("正在检测 UDP…", { exact: true }).waitFor();
  gate.resolve();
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
  await page.getByText("读不出外网接口，到「设置」里填写：nvram get wan_primary：exit 1", { exact: true }).waitFor();
  assert.match(await verdict(page, "unknown").innerText(), /无法判断[^]*TCP[^]*UDP[^]*再检测一次/);
  assert.equal(await verdict(page, "yes").count(), 0);
  assert.equal(await verdict(page, "no").count(), 0);
  // The details say why in the backend's words: the rows only read "unknown".
  await unfold(page, "检测选项和详情");
  await page.getByText("应答的服务器不到两台，没法判断能不能穿透。NAT 类型未定，TCP 不检测过滤方式", { exact: true }).waitFor();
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
  await page.getByLabel(zh["rule.localPort"], { exact: true }).fill("41005");
  await page.getByRole("button", { name: "只测这种协议", exact: true }).click();
  await verdict(page, "yes").waitFor();
  assert.deepEqual(requests.filter((r) => "proto" in r), [{ proto: "udp", port: 41005 }]);
  assert.doesNotMatch(await verdict(page, "yes").innerText(), /TCP/);
  for (const text of ["端口受限锥形（NAT3）", "203.0.113.45:41008", "访问不同服务器，公网地址不变", "只收联系过的地址和端口", "41005", "stun.example.net:3478"]) {
    await page.getByText(text, { exact: true }).first().waitFor();
  }
  // The rows say it all: the backend's sentence would only repeat them.
  assert.equal(await page.getByText("公网端口对所有目标都一样，可以穿透", { exact: false }).count(), 0);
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
  await openAddWizard(page);
  for (const _ of [1, 2]) {
    await choice(page, "其他设备或服务").click();
    await choose(page, "选择设备", "NAS · 192.168.77.10");
    await button(page, "返回").click();
  }
  assert.equal(calls(), 1, "the second picker uses the same list");
  await choice(page, "其他设备或服务").click();

  lanHosts.push({ ip: "192.168.77.20", name: "媒体主机", online: true });
  await page.getByRole("button", { name: "刷新设备列表", exact: true }).click();
  await page.getByLabel(DEVICE, { exact: true }).fill("192.168.77.20");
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

browserTest("from a new install to a rule without typing an address or meeting jargon", async (t) => {
  const { page, requests } = await open(t, { fresh: true, enabled: false, running: false });
  await openRules(page);
  // The whole page, not only what this test clicks.
  const plain = async () => assert.doesNotMatch(await page.getByRole("main").innerText(), JARGON);
  await plain();
  await button(page, "添加规则").click();
  await plain();
  await choice(page, "其他设备或服务").click();
  assert.equal(await focused(page.getByRole("heading", { name: "其他设备或服务", exact: true })), true);
  await choose(page, "选择设备", "NAS · 192.168.77.10");
  await page.getByLabel(PORT, { exact: true }).fill("5000");
  assert.equal(await page.getByLabel(zh["rule.name"], { exact: true }).inputValue(), "NAS");
  // Nobody to tell yet: no such choice, a hint instead.
  assert.equal(await page.getByRole("checkbox", { name: "地址变化时通知我" }).count(), 0);
  await page.getByText(/以后在「通知」页添加/).waitFor();
  await plain();
  await button(page, "创建规则").click();
  await page.getByText(zh["wizard.off"], { exact: true }).waitFor();
  await page.getByRole("listitem").filter({ hasText: "192.168.77.10:5000" }).first().waitFor();
  assert.equal(await page.getByRole("heading", { name: "其他设备或服务" }).count(), 0);
  await plain();
  assert.deepEqual(saves(requests).map((c) => c.rules.map(facts)), [[
    { name: "NAS", enabled: true, proto: "tcp", local_port: 41000, dnat: { mode: "fixed", host: "192.168.77.10", port: 5000 }, steps: [] },
  ]]);
});

browserTest("a rule from the wizard tells about a new address unless told not to", async (t) => {
  const { page, requests } = await open(t);
  for (const notify of [true, false]) {
    await openAddWizard(page);
    await choice(page, "其他设备或服务").click();
    await page.getByLabel(DEVICE, { exact: true }).fill("192.168.77.40");
    await page.getByLabel(PORT, { exact: true }).fill("3074");
    await page.getByLabel(zh["rule.name"], { exact: true }).fill("主机联机");
    await choose(page, zh["rule.proto"], "UDP（部分游戏、语音和 VPN）");
    const box = page.getByRole("checkbox", { name: "地址变化时通知我", exact: true });
    assert.equal(await box.isChecked(), true);
    if (!notify) await box.click();
    await button(page, "创建规则").click();
    await page.getByRole("heading", { name: "其他设备或服务" }).waitFor({ state: "detached" });
  }
  const [told, quiet] = saves(requests).map((c) => c.rules.at(-1));
  const rule = { name: "主机联机", enabled: true, proto: "udp", dnat: { mode: "fixed", host: "192.168.77.40", port: 3074 } };
  assert.deepEqual(facts(told), { ...rule, local_port: 41000, steps: ["notify"] });
  assert.equal(told.steps[0].channel, "", "the default channels");
  assert.deepEqual(facts(quiet), { ...rule, local_port: quiet.local_port, steps: [] });
  assert.notEqual(quiet.local_port, told.local_port);
  assert.notEqual(quiet.id, told.id);
  // The plugin runs: nothing to enable.
  assert.equal(await page.getByText(/插件还没启用/).count(), 0);
});

browserTest("a service on the router needs no device", async (t) => {
  const { page, requests } = await open(t);
  await openAddWizard(page);
  await choice(page, "其他设备或服务").click();
  await page.getByRole("checkbox", { name: "服务就在路由器上，不用转发", exact: true }).click();
  for (const label of [DEVICE, PORT]) assert.equal(await page.getByLabel(label, { exact: true }).isDisabled(), true);
  await page.getByText(/外网的连接会到路由器的 41000 端口/).waitFor();
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "其他设备或服务" }).waitFor({ state: "detached" });
  assert.deepEqual(facts(saves(requests)[0].rules.at(-1)), {
    name: "路由器", enabled: true, proto: "tcp", local_port: 41000, dnat: { mode: "none", host: "", port: 0 }, steps: ["notify"],
  });
});

browserTest("what the wizard is refused shows at its field", async (t) => {
  const { page, requests } = await open(t);
  await openAddWizard(page);
  await choice(page, "其他设备或服务").click();
  await button(page, "创建规则").click();
  await page.getByText(tr("save.failed", { n: 2 }), { exact: true }).waitFor();
  const device = page.getByLabel(DEVICE, { exact: true });
  const port = page.getByLabel(PORT, { exact: true });
  await until(() => focused(device), "the first field has the focus");
  for (const [field, issue] of [[device, "invalid_lan_ip"], [port, "invalid_port"]]) {
    assert.equal(await field.getAttribute("aria-invalid"), "true");
    const ids = (await field.getAttribute("aria-describedby")).split(" ");
    assert.equal(await page.locator(`#${CSS_ID(ids.at(-1))}`).innerText(), zh[`issue.${issue}`]);
  }
  await device.fill("192.168.77.10");
  await port.fill("70000");
  await button(page, "创建规则").click();
  await until(() => focused(port), "the port has the focus");
  assert.equal(await device.getAttribute("aria-invalid"), null);

  // Another tab and back: the form is as it was.
  await clickTab(page, zh["tab.apps"]);
  await openRules(page);
  assert.equal(await port.inputValue(), "70000");
  await port.fill("5000");
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "其他设备或服务" }).waitFor({ state: "detached" });
  assert.deepEqual(saves(requests).at(-1).rules.at(-1).dnat, { mode: "fixed", host: "192.168.77.10", port: 5000 });
});

browserTest("a configuration changed elsewhere: the wizard keeps the form and asks before dropping it", async (t) => {
  const { page, context, origin, url } = await open(t);
  await openAddWizard(page);
  await choice(page, "其他设备或服务").click();
  await page.getByLabel(DEVICE, { exact: true }).fill("192.168.77.10");
  const port = page.getByLabel(PORT, { exact: true });
  await port.fill("5000");
  await saveElsewhere(await otherPage(t, context, origin), url);
  await button(page, "创建规则").click();
  await page.getByText(zh["config.conflict"], { exact: true }).waitFor();
  assert.equal(await port.inputValue(), "5000");
  const asked = [];
  page.on("dialog", (d) => {
    asked.push(d.message());
    void (asked.length === 1 ? d.dismiss() : d.accept());
  });
  const reload = button(page, zh["save.reloadConfig"]);
  await reload.click();
  assert.equal(await port.inputValue(), "5000");
  await reload.click();
  await port.waitFor({ state: "detached" });
  assert.deepEqual(asked, [zh["dirty.confirm"], zh["dirty.confirm"]]);
});

browserTest("another page that opens a rule asks before it replaces a form of the wizard", async (t) => {
  const { page } = await open(t);
  const create = async (answer) => {
    await clickTab(page, zh["tab.apps"]);
    const asked = page.waitForEvent("dialog", { timeout: 8000 }).then((d) => d[answer]());
    await button(page, "创建规则").first().click();
    await asked;
  };
  await openAddWizard(page);
  await choice(page, "其他设备或服务").click();
  const port = page.getByLabel(PORT, { exact: true });
  await port.fill("5000");
  await create("dismiss");
  assert.equal(await port.inputValue(), "5000");
  await button(page, "返回").click();
  await choice(page, "qBittorrent").click();
  await choice(page, "新建连接").click();
  const address = page.getByLabel(zh["conn.url"], { exact: true });
  await address.fill("http://192.168.77.40:8080");
  await create("dismiss");
  assert.equal(await address.inputValue(), "http://192.168.77.40:8080");
  await create("accept");
  await page.getByRole("heading", { name: zh["rules.newTitle"], exact: true }).waitFor();
});

browserTest("the wizard hands what was filled in to the full editor", async (t) => {
  const { page } = await open(t);
  await openAddWizard(page);
  await choice(page, "其他设备或服务").click();
  await page.getByLabel(DEVICE, { exact: true }).fill("192.168.77.20");
  await page.getByLabel(PORT, { exact: true }).fill("8096");
  await button(page, "更多设置").click();
  await page.getByRole("heading", { name: zh["rules.newTitle"], exact: true }).waitFor();
  for (const [key, value] of [["rule.name", "客厅电视盒子"], ["rule.dnatHost", "192.168.77.20"]]) {
    assert.equal(await page.getByLabel(zh[key], { exact: true }).inputValue(), value);
  }
  const values = await page.getByRole("main").locator("input").evaluateAll((list) => list.map((el) => el.value));
  assert.ok(values.includes("8096"), `the port is in ${values.join(", ")}`);
});

browserTest("every way out of the wizard leads back", async (t) => {
  const { page, requests } = await open(t);
  await openAddWizard(page);
  // A step back per screen, with the choices as they were.
  for (const [what, title] of [["其他设备或服务", "其他设备或服务"], ["qBittorrent", "qBittorrent"]]) {
    await choice(page, what).click();
    await page.getByRole("heading", { name: title, exact: true }).waitFor();
    await button(page, "返回").click();
    await page.getByRole("heading", { name: "添加规则", exact: true }).waitFor();
  }
  await choice(page, "qBittorrent").click();
  await choice(page, "新建连接").click();
  await page.getByRole("heading", { name: "连接 qBittorrent", exact: true }).waitFor();
  await button(page, "返回").click();
  await button(page, "取消").click();
  await button(page, zh["rules.new"]).waitFor();
  // The expert entries.
  await openLucky(page);
  await button(page, "返回").click();
  await button(page, "从 Lucky 导入").click();
  await closeLucky(page);
  await button(page, zh["rules.new"]).waitFor();
  await openAddWizard(page);
  await button(page, "空白规则（高级）").click();
  await page.getByRole("heading", { name: zh["rules.newTitle"], exact: true }).waitFor();
  assert.deepEqual(saves(requests), []);
});

browserTest("an app with a connection: it is checked, then the rule follows it", async (t) => {
  const { page, requests } = await open(t);
  await openAddWizard(page);
  await choice(page, "qBittorrent").click();
  await choice(page, "用已有的连接「qBittorrent」").click();
  await page.getByText("连接正常，可以创建规则", { exact: true }).waitFor();
  assert.equal(await page.getByText(/连接已保存/).count(), 0, "it was there before");
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "qBittorrent", exact: true }).waitFor({ state: "detached" });
  assert.deepEqual(facts(saves(requests)[0].rules.at(-1)), {
    name: "qBittorrent", enabled: true, proto: "tcp", local_port: 41000,
    dnat: { mode: "follow", host: "192.168.77.10", port: 0 }, steps: ["qb", "notify"],
  });
  // One connection serves one rule: now it is taken.
  await openAddWizard(page);
  await choice(page, "qBittorrent").click();
  await page.getByText("「qBittorrent」正由规则「qBittorrent」使用。一个连接只能给一条规则用。", { exact: true }).waitFor();
  assert.equal(await choice(page, "用已有的连接").count(), 0);
  await choice(page, "新建连接").waitFor();
});

browserTest("a failed check says what it means and does not stop the wizard", async (t) => {
  const { page, requests } = await open(t);
  const start = async () => {
    await openAddWizard(page);
    await choice(page, "Download Station").click();
    await choice(page, "用已有的连接「Download Station」").click();
    await page.getByText("连接还没有通过检查", { exact: true }).waitFor();
  };
  await start();
  await page.getByText(/规则会创建，同步可能失败，修好后在「应用」页重新检查/).waitFor();
  // Fixed on the spot: trust the key, and the check runs again.
  await button(page, "信任这台 NAS").click();
  await page.getByText("连接正常，可以创建规则", { exact: true }).waitFor();
  assert.match(saves(requests)[0].apps.find((a) => a.id === "ds").fingerprint, /^[0-9a-f]{64}$/);
  assert.doesNotMatch(JSON.stringify(requests), /preview-ds-pass/);
});

browserTest("a rule can be created on a connection that failed its check", async (t) => {
  const { page, requests } = await open(t);
  await openAddWizard(page);
  await choice(page, "Download Station").click();
  await choice(page, "用已有的连接「Download Station」").click();
  await page.getByText("连接还没有通过检查", { exact: true }).waitFor();
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "Download Station", exact: true }).waitFor({ state: "detached" });
  const rule = saves(requests)[0].rules.at(-1);
  assert.deepEqual([rule.enabled, rule.dnat.mode, rule.steps[0].app], [true, "follow", "ds"]);
});

browserTest("a mistake in a new connection is corrected from its failed check", async (t) => {
  const { page, requests } = await open(t, { fresh: true });
  await openAddWizard(page);
  await choice(page, "Plex").click();
  await page.getByLabel(zh["conn.url"], { exact: true }).fill("http://192.168.77.20:32400");
  await choose(page, "登录方式", "路由器 IP 免登录");
  await button(page, "保存并检查").click();
  const refused = page.getByText(/没有登录权限（HTTP 401），检查登录方式/);
  await refused.waitFor();
  await page.getByText(/连接填错了，点「编辑」改/).waitFor();
  const form = page.getByRole("heading", { name: "连接 Plex", exact: true });
  await button(page, "编辑").click();
  await form.waitFor();
  assert.equal(await page.getByLabel(zh["conn.url"], { exact: true }).inputValue(), "http://192.168.77.20:32400");
  // Back shows the check it came from, still with its result.
  await button(page, "返回").click();
  await refused.waitFor();
  await button(page, "编辑").click();
  await choose(page, "登录方式", "手动填写令牌");
  await page.getByLabel("令牌（X-Plex-Token）", { exact: true }).fill("wizard-plex-token");
  await button(page, "保存并检查").click();
  await page.getByText("连接正常，可以创建规则", { exact: true }).waitFor();
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "Plex", exact: true }).waitFor({ state: "detached" });
  const sent = saves(requests);
  assert.deepEqual(sent.map((c) => c.apps.map((a) => [a.id, a.token])), [
    [["plex", ""]], [["plex", "wizard-plex-token"]], [["plex", ""]],
  ], "one connection, corrected in place; its token was sent once");
  assert.deepEqual(sent.map((c) => c.rules.length), [0, 0, 1]);
});

browserTest("a new Plex connection is linked and checked, then the rule is created", async (t) => {
  // Slow enough for the page, which asks once a second, to see the code.
  const { page, requests } = await open(t, { asyncStepMs: 300 });
  await openAddWizard(page);
  await choice(page, "Plex").click();
  await page.getByText("「Plex」正由规则「Plex」使用。一个连接只能给一条规则用。", { exact: true }).waitFor();
  await choice(page, "新建连接").click();
  assert.equal(await page.getByLabel("名称", { exact: true }).inputValue(), "Plex 2");
  await page.getByLabel(zh["conn.url"], { exact: true }).fill("http://192.168.77.40:32400");
  await button(page, zh["apps.saveAndLink"]).click();
  await page.getByText("连接已保存。现在离开的话，它会留在「应用」页。", { exact: true }).waitFor();
  await page.getByText("K7QX", { exact: true }).waitFor();
  assert.equal(await page.getByText("连接还没有通过检查", { exact: true }).count(), 0, "nothing to check yet");
  // Until the code is used there is only that to do, or to stop.
  for (const name of ["编辑", "检查连接", "创建规则"]) assert.equal(await button(page, name).count(), 0, name);
  await button(page, "停止关联").waitFor();
  await page.getByText("连接正常，可以创建规则", { exact: true }).waitFor();
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "Plex 2", exact: true }).waitFor({ state: "detached" });
  const [first, second] = saves(requests);
  assert.equal(first.rules.length, second.rules.length - 1, "the connection alone was saved first");
  assert.deepEqual(facts(second.rules.at(-1)), {
    name: "Plex 2", enabled: true, proto: "tcp", local_port: 41000,
    dnat: { mode: "fixed", host: "192.168.77.40", port: 32400 }, steps: [first.apps.at(-1).id, "notify"],
  });
});

browserTest("a connection by name asks which device it is", async (t) => {
  const { page, requests } = await open(t, { fresh: true });
  await openAddWizard(page);
  // Without a connection of the kind the form comes at once.
  await choice(page, "qBittorrent").click();
  await page.getByLabel(zh["conn.url"], { exact: true }).fill("http://nas.example.com:8080");
  await page.getByLabel(zh["conn.qb.apiKey"], { exact: true }).fill("qbt_wizardkey");
  await button(page, "保存并检查").click();
  await page.getByText("连接正常，可以创建规则", { exact: true }).waitFor();
  await button(page, "创建规则").click();
  const device = page.getByLabel(DEVICE, { exact: true });
  await until(() => focused(device), "the device has the focus");
  await choose(page, "选择设备", "NAS · 192.168.77.10");
  await button(page, "创建规则").click();
  await page.getByRole("heading", { name: "qBittorrent", exact: true }).waitFor({ state: "detached" });
  assert.deepEqual(saves(requests).at(-1).rules[0].dnat, { mode: "follow", host: "192.168.77.10", port: 0 });
  assert.doesNotMatch(await page.getByRole("main").innerText(), /qbt_wizardkey/);
});

browserTest("a new install is guided: test the network, add a rule, enable the plugin", async (t) => {
  const { page, requests } = await open(t, { fresh: true, enabled: false, running: false, nat: "dependent" });
  await openRules(page);
  const steps = page.getByRole("list", { name: "开始使用" }).locator(":scope > li");
  assert.equal(await steps.count(), 3);
  // The same test as on the Diagnostics page, with its result in place.
  await button(page, "开始检测").first().click();
  await verdict(page, "no").first().waitFor();
  assert.match(await steps.nth(0).innerText(), /检测网络[^]*不能穿透/);
  await button(page, zh["jump.diagnostics"]).click();
  await page.getByRole("tab", { name: zh["tab.diagnostics"], exact: true, selected: true }).waitFor();
  await verdict(page, "no").last().waitFor();
  assert.equal(requests.filter((r) => "proto" in r).length, 2, "the result came along");
  await openRules(page);
  assert.match(await steps.nth(2).innerText(), /启用插件[^]*未启用[^]*「概览」[^]*「启用」/);
  assert.equal(await steps.nth(2).getByRole("switch").count(), 0);
  await steps.nth(1).getByRole("button").click();
  await page.getByRole("heading", { name: "添加规则", exact: true }).waitFor();
});

browserTest("the first-run guide sees that the plugin is enabled", async (t) => {
  const { page } = await open(t, { fresh: true });
  await openRules(page);
  const last = page.getByRole("list", { name: "开始使用" }).locator(":scope > li").nth(2);
  assert.match(await last.innerText(), /启用插件[^]*已启用[^]*规则加好后马上开始工作/);
});

browserTest("the wizard left without a rule gives the focus back to the guide", async (t) => {
  const { page } = await open(t, { fresh: true });
  const add = button(page, "添加规则");
  await add.waitFor();
  assert.equal(await focused(add), false, "a page that just opened moves no focus");
  await add.click();
  await button(page, "取消").click();
  await until(() => focused(add), "the guide's button has the focus");
});

for (const [lang, L] of Object.entries(DICTIONARY)) {
  const press = (page, name) => button(page, name).click();
  const wizard = async (page) => {
    await openAddWizard(page);
    await speak(page, lang);
  };
  const phrase = (key) => L[key].split("{")[0];

  browserTest(`the first-run guide and the device form fit every width (${lang})`, async (t) => {
    const { page } = await open(t, { fresh: true, enabled: false, running: false, nat: { tcp: "independent", udp: "unknown" } });
    await openRules(page);
    await speak(page, lang);
    await fits(page, "the guide");
    await button(page, L["diag.natRun"]).first().click();
    await page.getByText(L["net.unknown"], { exact: true }).first().waitFor();
    await fits(page, "the guide with a result");
    await press(page, L["wizard.title"]);
    await fits(page, "the first screen");
    await choice(page, L["wizard.device"]).click();
    await press(page, L["apps.createRule"]);
    await page.getByRole("alert").first().waitFor();
    await fits(page, "the device form with issues");
    await page.getByRole("checkbox", { name: L["wizard.router"], exact: true }).click();
    await fits(page, "the device form for the router");
  });

  browserTest(`the app screens fit every width (${lang})`, async (t) => {
    const { page } = await open(t, { longData: true, asyncStepMs: 2000 });
    await wizard(page);
    await choice(page, "Plex").click();
    await fits(page, "the connections");
    await choice(page, L["wizard.new"]).click();
    await fits(page, "a new Plex connection");
    await page.getByLabel(L["conn.url"], { exact: true }).fill("http://nas.example.com:32400");
    await press(page, L["apps.saveAndLink"]);
    await page.getByText("K7QX", { exact: true }).waitFor();
    await fits(page, "a connection being linked");
    // Stopping leaves the choice: link again, or create the rule as it is.
    await press(page, L["apps.link.stop"]);
    await button(page, L["apps.guide.plex.link"]).waitFor();
    await page.getByText(L["wizard.failed"], { exact: true }).waitFor();
  });

  browserTest(`a failed check fits every width (${lang})`, async (t) => {
    const { page } = await open(t);
    await wizard(page);
    await choice(page, "Download Station").click();
    await choice(page, phrase("wizard.use")).click();
    await page.getByText(L["wizard.failed"], { exact: true }).waitFor();
    await fits(page, "a failed check");
    await press(page, L["common.edit"]);
    await button(page, L["apps.saveAndCheck"]).waitFor();
    await fits(page, "the connection to correct");
  });
}

browserTest("the Apps page names the rule that uses a connection; a free one can get a rule", async (t) => {
  const { page } = await open(t);
  await clickTab(page, zh["tab.apps"]);
  await page.getByText("让下载器和 Plex 自动跟上变化的公网端口。", { exact: true }).waitFor();
  const row = (url) => page.getByRole("listitem").filter({ hasText: url }).first();
  const create = (url) => row(url).getByRole("button", { name: "创建规则", exact: true });
  const [plex, qb] = ["http://192.168.77.20:32400", "http://192.168.77.10:8080"];
  await row(plex).getByText("由规则「Plex」使用", { exact: true }).waitFor();
  assert.equal(await create(plex).count(), 0);
  await row(qb).getByText("还没有规则使用", { exact: true }).waitFor();
  assert.equal(await create(qb).count(), 1);
  // The page speaks plainly until something is opened.
  assert.doesNotMatch(await card(page, "应用连接").innerText(), JARGON);
});

browserTest("without connections the Apps page says what to do next", async (t) => {
  const { page } = await open(t, { fresh: true });
  await clickTab(page, zh["tab.apps"]);
  await page.getByText("还没有应用连接", { exact: true }).waitFor();
  await page.getByText("选好应用，点「添加连接」。检查通过后，就能为它创建规则。", { exact: true }).waitFor();
  await button(page, "添加连接").click();
  assert.equal(await page.getByLabel("名称", { exact: true }).inputValue(), "qBittorrent");
});

browserTest("a connection folds its rare settings; a refused one opens them", async (t) => {
  const { page, requests } = await open(t);
  await clickTab(page, zh["tab.apps"]);
  const row = page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first();
  await row.getByRole("button", { name: "编辑", exact: true }).click();
  await row.getByText("ID qb · 每 10 分钟检查一次", { exact: true }).waitFor();
  const id = page.getByLabel("ID", { exact: true });
  assert.equal(await id.count(), 0);
  await unfold(row, "高级设置");
  assert.equal(await id.inputValue(), "qb");
  const interval = page.getByLabel("定期检查间隔（秒）", { exact: true });
  await interval.fill("30");
  const fold = row.getByRole("button", { name: "收起 高级设置", exact: true });
  await fold.click();
  assert.equal(await interval.count(), 0);
  await row.getByRole("button", { name: "保存", exact: true }).click();
  await until(() => focused(interval), "the refused field is open and has the focus");
  assert.equal(await fold.isDisabled(), true, "it cannot be hidden again before it is fixed");
  // Not a number at all: nothing to send, and the field stays in sight.
  const sent = saves(requests).length;
  await interval.fill("");
  await row.getByRole("button", { name: "保存", exact: true }).click();
  await page.getByText(zh["save.invalidNumber"], { exact: true }).waitFor();
  assert.equal(await fold.isDisabled(), true);
  assert.equal(saves(requests).length, sent);
  await interval.fill("1800");
  await row.getByRole("button", { name: "保存", exact: true }).click();
  await row.getByText("每 30 分钟检查一次", { exact: true }).waitFor();
});

for (const [where, save] of [["on the Apps page", "保存"], ["in the wizard", "保存并检查"]]) {
  browserTest(`a key trusted while its connection is edited ${where} survives the next save`, async (t) => {
    const { page, requests } = await open(t);
    if (save === "保存") {
      await clickTab(page, zh["tab.apps"]);
      const row = page.getByRole("listitem").filter({ hasText: "https://192.168.77.20:5001" }).first();
      await button(row, "编辑").click();
      // The card's own button rests while the editor is open.
      await button(row, "检查连接").last().click();
    } else {
      await openAddWizard(page);
      await choice(page, "Download Station").click();
      await choice(page, "用已有的连接").click();
      await page.getByText("连接还没有通过检查", { exact: true }).waitFor();
      await button(page, "编辑").click();
    }
    await button(page, "信任这台 NAS").click();
    await page.getByText(/是信任过的那台 NAS/).waitFor();
    assert.equal(await button(page, save).isDisabled(), true, "nothing is left to save");
    await page.getByLabel("名称", { exact: true }).fill("NAS 下载");
    await button(page, save).click();
    await until(() => saves(requests).length === 2, "both saves are in");
    const [trusted, renamed] = saves(requests).map((c) => c.apps.find((a) => a.id === "ds"));
    assert.match(trusted.fingerprint, /^[0-9a-f]{64}$/);
    assert.deepEqual([renamed.name, renamed.fingerprint], ["NAS 下载", trusted.fingerprint]);
  });
}

browserTest("the question to save before linking stays the same while the page refreshes", async (t) => {
  const { page } = await open(t);
  await clickTab(page, zh["tab.apps"]);
  const row = page.getByRole("listitem").filter({ hasText: "http://192.168.77.20:32400" }).first();
  await button(row, "编辑").click();
  await choose(page, "登录方式", "关联 Plex 账号（推荐）");
  await button(row, "关联 Plex 账号").click();
  const ask = page.getByRole("alertdialog");
  await ask.getByText("先保存再关联", { exact: true }).waitFor();
  // Coming back to the page reads the status at once.
  const calls = countCalls(page, "status");
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await until(() => calls() > 0, "the status was read again");
  await page.waitForTimeout(300);
  assert.match(await ask.innerText(), /先保存再关联[^]*保存并关联/);
  await button(ask, "保存并关联").click();
  await page.getByText("已关联 Plex 账号", { exact: true }).first().waitFor();
});

browserTest("the access note fits the way of signing in", async (t) => {
  const { page } = await open(t);
  await clickTab(page, zh["tab.apps"]);
  const row = page.getByRole("listitem").filter({ hasText: "http://192.168.77.10:8080" }).first();
  await row.getByRole("button", { name: "编辑", exact: true }).click();
  await row.getByText(/密码或密钥只保存在路由器上/).waitFor();
  await choose(page, "登录方式", "IP 白名单免登录");
  await row.getByText(/^不建议用白名单/).waitFor();
  await row.getByText(/经路由器转发过来的局域网设备也不用登录/).waitFor();
  assert.equal(await row.getByText(/密码或密钥只保存在路由器上/).count(), 0);
});

for (const [lang, L] of Object.entries(DICTIONARY)) {
  browserTest(`the Apps page fits every width (${lang})`, async (t) => {
    const { page } = await open(t, { lang, longData: true });
    await clickTab(page, L["tab.apps"]);
    await fits(page, "the connections");
    const row = page.getByRole("listitem").filter({ hasText: "https://192.168.77.20:5001" }).first();
    await row.getByRole("button", { name: L["apps.check"], exact: true }).click();
    await button(page, L["apps.trust.button"]).waitFor();
    await fits(page, "the guide with a failed check");
    await row.getByRole("button", { name: L["common.edit"], exact: true }).click();
    await row.getByRole("button", { name: `${L["common.expand"]} ${L["common.advanced"]}`, exact: true }).click();
    await fits(page, "the editor with everything open");
  });

  browserTest(`the Lucky import fits every width (${lang})`, async (t) => {
    const { page } = await open(t);
    await openLucky(page);
    await speak(page, lang);
    await fits(page, "reading from Lucky");
    await page.getByRole("tab", { name: L["lucky.fromJson"], exact: true }).click();
    await page.getByLabel(L["lucky.json"], { exact: true }).fill("{}");
    await page.getByRole("checkbox", { name: L["lucky.scripts"], exact: true }).click();
    await button(page, L["lucky.run"]).click();
    await page.getByText(L["lucky.skippedTitle"].split("{n}")[0], { exact: false }).first().waitFor();
    await fits(page, "the result of an import");
  });
}
