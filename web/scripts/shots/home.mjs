// The status and the rules: the states of the home page, the rule editor and the details of a rule.
import { en } from "../../src/i18n/en.ts";
import { zhCN } from "../../src/i18n/zh-CN.ts";

/** The first button that either language calls `name(dictionary)`. */
const button = (page, name) => {
  const of = (dict) => page.getByRole("button", { name: name(dict), exact: true });
  return of(zhCN).or(of(en)).first();
};
const editRule = (page) => button(page, (d) => d["common.edit"]).click();
const openRecord = (page) => button(page, (d) => d["common.details"]).click();
const openDetails = (page) => button(page, (d) => `${d["common.expand"]} ${d["overview.details"]}`).click();
/** The editor on a blank rule, from the add wizard. */
const newRule = async (page) => {
  await button(page, (d) => d["rules.new"]).click();
  await button(page, (d) => d["wizard.blank"]).click();
};
/** The editor with every step and everything folded open. */
const editAll = async (page) => {
  await editRule(page);
  const closed = page.getByRole("button", { name: /^(编辑$|Edit$|展开 |Expand )/ });
  while (await closed.count()) await closed.first().click();
};

// Everything the home page can complain about at once.
const trouble = {
  clock: false,
  fw: { ok: false, message: "ppp0 上缺少插件的转发入口", forward_dnat: false, warnings: ["-A PREROUTING -i ppp0 -p tcp --dport 41002 -j DNAT --to-destination 192.168.77.99:32400"] },
  persist: { ok: false, message: "写入 state.json 失败：设备上没有空间", held: 3 },
  rules: {
    qb: { phase: "conflict", conflict: "external", current: null, error: "端口 41001 已被其他程序占用" },
    plex: { target_ok: false, keepalive: "www.example.com:80：请求超时" },
  },
};

export default async function shots(capture) {
  await capture("rule-editor-dark-1000", { after: editRule });
  await capture("rule-editor-light-420", { mode: "light", width: 420, after: editRule });
  await capture("rule-editor-en-1000", { lang: "en", after: editRule });
  await capture("rule-editor-new-dark-1000", { after: newRule });
  await capture("rule-editor-new-en-light-420", { lang: "en", mode: "light", width: 420, after: newRule });
  await capture("rule-editor-open-dark-1000", { after: editAll });
  await capture("rule-editor-open-en-light-420", { lang: "en", mode: "light", width: 420, after: editAll });
  await capture("run-record-dark-1000", { after: openRecord });
  await capture("run-record-light-754", { mode: "light", host: 754, after: openRecord });
  await capture("run-record-dark-420", { width: 420, after: openRecord });
  await capture("run-record-en-dark-754", { lang: "en", host: 754, server: { warning: true }, after: openRecord });
  await capture("overview-details-dark-1000", { after: openDetails });
  // A PREROUTING rule that may catch some traffic (DNAT still complete), and one that catches it all.
  await capture("overview-warning-dark-1000", { server: { warning: true } });
  await capture("overview-shadowed-dark-1000", { server: { shadowed: true } });
  await capture("run-record-shadowed-dark-754", { host: 754, server: { shadowed: true }, after: openRecord });
  await capture("overview-trouble-dark-1000", { server: { statusPatch: trouble } });
  await capture("overview-trouble-en-light-420", { lang: "en", mode: "light", width: 420, server: { statusPatch: trouble } });
  await capture("overview-disabled-light-1000", { mode: "light", server: { enabled: false, running: false } });
  await capture("overview-stopped-dark-1000", { server: { running: false } });
  await capture("overview-fresh-dark-1000", { server: { fresh: true } });
  await capture("overview-en-dark-420", { lang: "en", width: 420 });
}
