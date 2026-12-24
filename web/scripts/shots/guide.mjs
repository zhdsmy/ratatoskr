// Adding a rule, the Lucky import, the apps and the diagnostics.
import { en } from "../../src/i18n/en.ts";
import { zhCN } from "../../src/i18n/zh-CN.ts";

const press = (page, name) => page.getByRole("button", { name, exact: true }).click();

export default async function shots(capture) {
  await capture("lucky-import-dark-1000", {
    tab: "rules",
    after: async (page) => {
      await press(page, "新建规则");
      await press(page, "从 Lucky 导入");
    },
  });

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
