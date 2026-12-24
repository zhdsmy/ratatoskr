// Adding a rule, the Lucky import, the apps and the diagnostics.
export default async function shots(capture) {
  await capture("lucky-import-dark-1000", {
    tab: "rules",
    after: async (page) => {
      await page.getByRole("button", { name: "新建规则", exact: true }).click();
      await page.getByRole("button", { name: "从 Lucky 导入", exact: true }).click();
    },
  });
  await capture("diagnostics-run-dark-1000", {
    tab: "diagnostics",
    after: async (page) => {
      await page.getByRole("button", { name: "运行检查" }).click();
      await page.getByRole("button", { name: "开始检测" }).click();
      await page.getByText("端口受限锥形", { exact: false }).first().waitFor();
    },
  });
  await capture("diagnostics-en-dark-1000", { lang: "en", tab: "diagnostics" });
}
