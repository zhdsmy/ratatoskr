// Adding a rule, the first-run guide, the Lucky import, the apps and the diagnostics.
import { en } from "../../src/i18n/en.ts";
import { zhCN } from "../../src/i18n/zh-CN.ts";

const press = (page, name) => page.getByRole("button", { name, exact: true }).first().click();
/** A choice of the add wizard: a button that starts with `title`. */
const pick = (page, title) => page.getByRole("button", { name: new RegExp(`^${title}`) }).first().click();

/** Goes to the list of rules: a tab of its own, or part of the overview. */
async function rules(page, L) {
  const tab = L["tab.rules"] && page.getByRole("tab", { name: L["tab.rules"], exact: true });
  if (tab && (await tab.count()) > 0) await tab.click();
}

/** Opens the add wizard and picks `what` on its first screen. */
async function wizard(page, L, what) {
  await rules(page, L);
  await press(page, L["rules.new"]);
  if (what) await pick(page, what);
}

const FRESH = { fresh: true, enabled: false, running: false };

export default async function shots(capture) {
  // The first-run guide, before and after the network test.
  await capture("onboarding-light-1000", { mode: "light", server: FRESH, after: (page) => rules(page, zhCN) });
  await capture("onboarding-en-dark-360", {
    lang: "en", width: 360, host: 360, server: { ...FRESH, nat: "dependent" },
    after: async (page) => {
      await rules(page, en);
      await press(page, en["diag.natRun"]);
      await page.getByText(en["net.no"], { exact: true }).first().waitFor();
    },
  });

  // The add wizard: its first screen, a device, an app.
  await capture("wizard-dark-1000", { after: (page) => wizard(page, zhCN) });
  await capture("wizard-device-light-1000", {
    mode: "light",
    after: async (page) => {
      await wizard(page, zhCN, zhCN["wizard.device"]);
      await page.getByRole("combobox", { name: zhCN["host.pick"], exact: true }).click();
      await page.getByRole("option").first().click();
      await press(page, zhCN["apps.createRule"]);
      await page.getByRole("alert").first().waitFor();
    },
  });
  await capture("wizard-device-en-dark-360", {
    lang: "en", width: 360, host: 360,
    after: async (page) => {
      await wizard(page, en, en["wizard.device"]);
      await page.getByRole("checkbox", { name: en["wizard.router"], exact: true }).click();
    },
  });
  await capture("wizard-connection-light-420", {
    mode: "light", width: 420, host: 420, server: { fresh: true },
    after: (page) => wizard(page, zhCN, zhCN["apps.type.qbittorrent"]),
  });
  await capture("wizard-check-dark-1000", {
    after: async (page) => {
      await wizard(page, zhCN, zhCN["apps.type.downloadstation"]);
      await pick(page, zhCN["wizard.use"].split("{")[0]);
      await page.getByText(zhCN["wizard.failed"], { exact: true }).waitFor();
    },
  });
  await capture("wizard-link-en-light-1000", {
    lang: "en", mode: "light", server: { asyncStepMs: 1000 },
    after: async (page) => {
      await wizard(page, en, "Plex");
      await pick(page, en["wizard.new"]);
      await page.getByLabel(en["conn.url"], { exact: true }).fill("http://192.168.77.40:32400");
      await press(page, en["apps.saveAndLink"]);
      await page.getByText("K7QX", { exact: true }).waitFor();
    },
  });

  // The Lucky import.
  await capture("lucky-import-dark-1000", { after: (page) => wizard(page, zhCN, zhCN["lucky.open"]) });
  await capture("lucky-imported-en-light-420", {
    lang: "en", mode: "light", width: 420, host: 420,
    after: async (page) => {
      await wizard(page, en, en["lucky.open"]);
      await page.getByRole("tab", { name: en["lucky.fromJson"], exact: true }).click();
      await page.getByLabel(en["lucky.json"], { exact: true }).fill("{}");
      await page.getByRole("checkbox", { name: en["lucky.scripts"], exact: true }).click();
      await press(page, en["lucky.run"]);
      await page.getByText(en["lucky.reviewDesc"], { exact: true }).waitFor();
    },
  });

  // The apps: the connections, a failed check, the editor, nothing yet.
  await capture("apps-light-1000", { tab: "apps", mode: "light" });
  await capture("apps-check-dark-1000", {
    tab: "apps",
    after: async (page) => {
      await page.getByRole("button", { name: zhCN["apps.check"], exact: true }).last().click();
      await page.getByRole("button", { name: zhCN["apps.trust.button"], exact: true }).waitFor();
    },
  });
  await capture("apps-edit-en-dark-360", {
    lang: "en", tab: "apps", width: 360, host: 360,
    after: async (page) => {
      await page.getByRole("button", { name: en["common.edit"], exact: true }).last().click();
      await press(page, `${en["common.expand"]} ${en["common.advanced"]}`);
    },
  });
  await capture("apps-empty-light-420", { tab: "apps", mode: "light", width: 420, host: 420, server: FRESH });

  // The verdicts: can, cannot, cannot tell; each protocol on its own.
  const diagnose = (L) => async (page) => {
    await press(page, L["diag.natRun"]);
    await press(page, L["diag.doctorRun"]);
    await page.getByText(L["check.vts"], { exact: true }).waitFor();
    await page.getByRole("button", { name: L["diag.natRun"], exact: true, disabled: false }).waitFor();
  };
  await capture("diagnostics-yes-light-1000", { tab: "diagnostics", mode: "light", after: diagnose(zhCN) });
  await capture("diagnostics-no-dark-1000", { tab: "diagnostics", server: { nat: { tcp: "independent", udp: "dependent" } }, after: diagnose(zhCN) });
  await capture("diagnostics-unknown-dark-360", {
    tab: "diagnostics", width: 360, host: 360,
    server: { nat: { tcp: "unknown", udp: "error" }, sshKey: false },
    after: diagnose(zhCN),
  });
  await capture("diagnostics-en-light-420", {
    lang: "en", mode: "light", tab: "diagnostics", width: 420, host: 420,
    server: { nat: "dependent" },
    after: async (page) => {
      await diagnose(en)(page);
      await press(page, `${en["common.expand"]} ${en["diag.natMore"]}`);
    },
  });
}
