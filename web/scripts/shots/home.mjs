// The status and the rules: the states of the home page, the rule editor and the details of a rule.
const click = (name) => async (page) => {
  await page.getByRole("button", { name }).first().click();
};
const editRule = click(/^(编辑|Edit)$/);
const openRecord = click(/^(详情|Details)$/);
const openDetails = click(/^(展开 运行详情|Expand Service details)$/);

// Everything the home page can complain about at once.
const trouble = {
  clock: false,
  fw: { ok: false, message: "缺少跳转规则", forward_dnat: false, warnings: ["-A PREROUTING -i ppp0 -p tcp --dport 41002 -j DNAT --to-destination 192.168.77.99:32400"] },
  persist: { ok: false, message: "写入 state.json 失败：设备上没有空间", held: 3 },
  rules: {
    qb: { phase: "conflict", conflict: "external", current: null, error: "端口 41001 已被其他程序占用" },
    plex: { target_ok: false, keepalive: "www.example.com:80 连接超时" },
  },
};

export default async function shots(capture) {
  await capture("rule-editor-dark-1000", { after: editRule });
  await capture("rule-editor-light-420", { mode: "light", width: 420, after: editRule });
  await capture("rule-editor-en-1000", { lang: "en", after: editRule });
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
