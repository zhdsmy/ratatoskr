// The notifications and the settings in a browser: what is folded away, what a
// refused save shows, and that every screen fits.
import assert from "node:assert/strict";
import { browserTest, clickTab, en, layoutProblems, openPreview, ready, tr, unfold, zh } from "./fixture.mjs";

const button = (scope, name) => scope.getByRole("button", { name, exact: true });
/** Waits until a refused field that holds `value` has the focus. */
const refused = (page, value) => page.waitForFunction((text) => {
  const el = document.getElementById("ratatoskr-app").shadowRoot.activeElement;
  return el?.getAttribute("aria-invalid") === "true" && el.value === text;
}, value);

browserTest("the first channel of a new install gets the problem alerts; the next one is only added", async (t) => {
  const requests = [];
  const { page, url } = await openPreview(t, { fresh: true, onUpload: (_name, text) => requests.push(text) });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  // Without a channel there is nothing to set yet.
  await page.getByText(zh["notify.addFirst"], { exact: true }).waitFor();
  assert.equal(await page.getByRole("switch").count(), 0);

  for (const name of ["phone", "tablet"]) {
    await button(page, zh["channels.add"]).click();
    const added = page.getByRole("listitem").filter({ hasText: zh["channels.add"] });
    await added.getByLabel(zh["channel.name"], { exact: true }).fill(name);
    await added.getByLabel(zh["channel.bark.key"], { exact: true }).fill(`preview-${name}`);
    await button(added, zh["common.save"]).click();
    await added.waitFor({ state: "detached" });
    const { config } = JSON.parse(requests.findLast((b) => b.includes('"config"')));
    assert.equal(config.channels.at(-1).id, name);
    assert.deepEqual(config.notify.channels, ["phone"]);
  }
  assert.equal(await page.getByRole("checkbox", { name: "phone", exact: true }).isChecked(), true);
  assert.equal(await page.getByRole("checkbox", { name: "tablet", exact: true }).isChecked(), false);
});

browserTest("a channel shows what it needs; a refused field opens the folded rest and has the focus", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  const row = page.getByRole("listitem").filter({ hasText: "Bark 手机" });
  await button(row, zh["common.edit"]).click();
  await row.getByLabel(zh["channel.bark.key"], { exact: true }).waitFor();
  const icon = row.getByLabel(zh["channel.bark.icon"], { exact: true });
  const id = row.getByLabel(zh["channel.id"], { exact: true });
  assert.deepEqual([await icon.count(), await id.count()], [0, 0], "folded at first");
  await unfold(row, zh["common.advanced"]);
  assert.equal(await id.inputValue(), "bark");
  await icon.fill("example");
  const fold = button(row, `${zh["common.collapse"]} ${zh["common.advanced"]}`);
  await fold.click();
  await icon.waitFor({ state: "detached" });
  await button(row, zh["common.save"]).click();
  await refused(page, "example");
  await row.getByText(zh["issue.invalid_url"], { exact: false }).waitFor();
  assert.equal(await fold.isDisabled(), true, "what must be fixed cannot be folded away");
});

browserTest("a refused notification text opens its section at the event that is wrong", async (t) => {
  const { page, url } = await openPreview(t);
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  // Folded, the section names the events with their own text.
  await page.getByText(tr("notify.templatesCustom", { names: zh["notify.event.failure"] }), { exact: true }).waitFor();
  const title = page.getByLabel(zh["notify.tplTitle"], { exact: true });
  assert.equal(await title.count(), 0, "folded at first");
  await unfold(page, zh["notify.templates"]);
  await page.getByRole("tab", { name: zh["notify.event.down"], exact: true }).click();
  await title.fill("{{nope}}");
  await page.getByRole("tab", { name: zh["notify.event.success"], exact: true }).click();
  const fold = button(page, `${zh["common.collapse"]} ${zh["notify.templates"]}`);
  await fold.click();
  await title.waitFor({ state: "detached" });
  await button(page, zh["common.save"]).click();
  await refused(page, "{{nope}}");
  await page.getByRole("tab", { selected: true }).filter({ hasText: zh["notify.event.down"] }).waitFor();
  assert.equal(await fold.isDisabled(), true, "what must be fixed cannot be folded away");
});

browserTest("the last problem alert says what it was about, who did not get it, and why once", async (t) => {
  const { page, url } = await openPreview(t, { warning: true });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.channels"]);
  const last = page.getByText(zh["notify.last"], { exact: true }).locator("..");
  const text = await last.innerText();
  // One channel got it. "Succeeded" beside "Sync failed" would read as a contradiction.
  assert.match(text, new RegExp(`${zh["notify.kind.failure"]}\\s+${zh["delivery.state.partial"]}`));
  assert.ok(text.includes(`Telegram${zh["punct.colon"]}${zh["delivery.channel.failed"]}`), text);
  assert.equal(text.split("连接超时").length, 2, text);
});

browserTest("the settings offer to trust a host once there is a key to log in with", async (t) => {
  const { page, url } = await openPreview(t, { sshKey: false });
  await page.goto(url);
  await ready(page);
  await clickTab(page, zh["tab.settings"]);
  await page.getByText(zh["ssh.noKey"], { exact: true }).waitFor();
  const target = page.getByLabel(zh["ssh.target"], { exact: true });
  assert.equal(await target.count(), 0);
  await button(page, zh["ssh.generate"]).click();
  await target.fill("admin@192.168.77.20");
  await button(page, zh["ssh.readKeys"]).click();
  await button(page, zh["ssh.trustKey"]).click();
  await page.getByText(tr("ssh.trustedLogin", { host: "192.168.77.20:22" }), { exact: true }).waitFor();
});

// ---- Layout ------------------------------------------------------------------

for (const lang of ["zh-CN", "en"]) {
  const L = lang === "en" ? en : zh;
  const field = (page, key) => page.getByLabel(L[key], { exact: true });
  const unfoldAll = async (page) => {
    const folded = page.getByRole("button", { name: new RegExp(`^${L["common.expand"]} `) });
    while (await folded.count()) await folded.first().click();
  };
  /** Every screen of the two pages: the server's options, the tab, and the way through it; `fits` checks the screen at every width. */
  const screens = [
    [{ longData: true, webhook: true }, "tab.channels", async (page, fits) => {
      await fits("channels");
      await button(page, L["channel.test"]).first().click();
      await page.getByText(L["channel.testSent"], { exact: true }).waitFor();
      for (const type of ["bark", "telegram", "webhook"]) {
        await button(page, L["common.edit"]).nth(["bark", "telegram", "webhook"].indexOf(type)).click();
        await unfoldAll(page);
        await fits(`${type} channel, all open`);
        await button(page, L["common.collapse"]).click();
      }
      // Fewer default channels, and a text that is refused.
      await page.getByRole("checkbox").first().click();
      await field(page, "notify.tplBody").fill("{{addr}}\n{{nope}}");
      await button(page, L["common.save"]).click();
      await button(page.getByRole("alertdialog"), L["common.save"]).click();
      await page.locator('[aria-invalid="true"]').waitFor();
      await fits("refused text");
    }],
    [{ fresh: true }, "tab.channels", async (page, fits) => {
      await fits("no channel");
      await button(page, L["channels.add"]).click();
      await button(page, L["common.save"]).click();
      await page.locator('[aria-invalid="true"]').waitFor();
      await fits("refused new channel");
    }],
    [{}, "tab.settings", async (page, fits) => {
      await fits("settings");
      await field(page, "settings.stunServers").fill("stun.example.net:3478");
      await page.getByText(L["settings.validateOne"], { exact: true }).waitFor();
      await button(page, L["ssh.import"]).click();
      await field(page, "ssh.target").fill("admin@deny.example.net");
      await button(page, L["ssh.readKeys"]).click();
      await button(page, L["ssh.trustKey"]).waitFor();
      await unfoldAll(page);
      await fits("settings, all open");
      await button(page, L["ssh.trustKey"]).click();
      await button(page, L["ssh.trustKey"]).waitFor({ state: "detached" });
      await fits("trusted host");
    }],
    [{ sshKey: false }, "tab.settings", (page, fits) => fits("no key")],
  ];
  for (const colorScheme of ["light", "dark"]) {
    browserTest(`the notifications and the settings fit hosts of 754, 420, 360 and 320 px (${lang}, ${colorScheme})`, async (t) => {
      await Promise.all(screens.map(async ([options, tab, walk]) => {
        const { browser, url } = await openPreview(t, { lang, mode: colorScheme, ...options });
        const page = await browser.newPage({ viewport: { width: 1000, height: 900 }, colorScheme, reducedMotion: "reduce" });
        page.setDefaultTimeout(8000);
        await page.goto(url);
        await ready(page);
        await clickTab(page, L[tab]);
        await walk(page, async (name) => {
          for (const width of [320, 360, 420, 754]) {
            // 754 px is the plugin's area in the 1000 px firmware page.
            await page.setViewportSize({ width: width === 754 ? 1000 : width, height: 900 });
            await page.evaluate((w) => {
              document.getElementById("ratatoskr-app").style.width = `${w}px`;
              return new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            }, width);
            assert.deepEqual(await page.evaluate(layoutProblems), [], `${name} ${width}px`);
          }
        });
      }));
    });
  }
}
