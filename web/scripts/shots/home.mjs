// The status and the rules: the rule editor, the run record and the states of the overview.
const editRule = async (page) => {
  await page.getByRole("button", { name: /^(编辑|Edit)$/ }).first().click();
};
const openRecord = async (page) => {
  await page.getByRole("button", { name: /^(执行记录|Run record)$/ }).first().click();
};

export default async function shots(capture) {
  await capture("rule-editor-dark-1000", { tab: "rules", after: editRule });
  await capture("rule-editor-light-420", { tab: "rules", mode: "light", width: 420, after: editRule });
  await capture("rule-editor-en-1000", { lang: "en", tab: "rules", after: editRule });
  await capture("run-record-dark-1000", { tab: "rules", after: openRecord });
  await capture("run-record-light-754", { tab: "rules", mode: "light", host: 754, after: openRecord });
  await capture("run-record-dark-420", { tab: "rules", width: 420, after: openRecord });
  await capture("run-record-en-dark-754", { lang: "en", tab: "rules", host: 754, server: { warning: true }, after: openRecord });
  // A PREROUTING rule that may catch some traffic (DNAT still complete), and one that catches it all.
  await capture("overview-warning-dark-1000", { server: { warning: true } });
  await capture("overview-shadowed-dark-1000", { server: { shadowed: true } });
  await capture("run-record-shadowed-dark-754", { tab: "rules", host: 754, server: { shadowed: true }, after: openRecord });
  await capture("overview-disabled-light-1000", { mode: "light", server: { enabled: false, running: false } });
  await capture("overview-en-dark-420", { lang: "en", width: 420 });
}
