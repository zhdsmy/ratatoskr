// The notifications and the settings.
import { en } from "../../src/i18n/en.ts";
import { zhCN } from "../../src/i18n/zh-CN.ts";

/** The buttons that either language calls `name(dictionary)`. */
const buttons = (page, name) => {
  const of = (dict) => page.getByRole("button", { name: name(dict), exact: true });
  return of(zhCN).or(of(en));
};
const field = (page, name) => page.getByLabel(name(zhCN), { exact: true }).or(page.getByLabel(name(en), { exact: true }));
const unfold = (page, name) => buttons(page, (d) => `${d["common.expand"]} ${name(d)}`).first().click();
/** The editor of the `n`th channel with its advanced settings open. */
const channel = (n) => async (page) => {
  await buttons(page, (d) => d["common.edit"]).nth(n).click();
  await unfold(page, (d) => d["common.advanced"]);
};
/** A refused save: a server address and a template with mistakes, folded away before saving. */
const refused = async (page) => {
  await unfold(page, (d) => d["notify.templates"]);
  await field(page, (d) => d["notify.tplBody"]).fill("{{addr}}\n{{nope}}");
  await buttons(page, (d) => `${d["common.collapse"]} ${d["notify.templates"]}`).click();
  await buttons(page, (d) => d["common.save"]).click();
  await field(page, (d) => d["notify.tplBody"]).waitFor();
};
/** The host keys of a server that takes no login, then trusted. */
const trust = async (page) => {
  await field(page, (d) => d["ssh.target"]).fill("admin@192.168.77.20");
  await buttons(page, (d) => d["ssh.readKeys"]).click();
  await buttons(page, (d) => d["ssh.trustKey"]).waitFor();
};

export default async function shots(capture) {
  const channels = { tab: "channels", server: { webhook: true } };
  await capture("channels-light-1000", { ...channels, mode: "light" });
  await capture("channels-dark-754", { ...channels, host: 754 });
  await capture("channels-en-dark-420", { ...channels, lang: "en", width: 420 });
  await capture("channels-light-320", { ...channels, mode: "light", width: 320 });
  await capture("channels-fresh-dark-1000", { tab: "channels", server: { fresh: true } });
  await capture("channel-bark-dark-1000", { ...channels, after: channel(0) });
  await capture("channel-telegram-en-light-754", { ...channels, lang: "en", mode: "light", host: 754, after: channel(1) });
  await capture("channel-webhook-dark-1000", { ...channels, after: channel(2) });
  await capture("channel-webhook-light-360", { ...channels, mode: "light", width: 360, after: channel(2) });
  await capture("alerts-refused-dark-1000", { ...channels, after: refused });
  await capture("alerts-refused-en-light-360", { ...channels, lang: "en", mode: "light", width: 360, after: refused });
  await capture("settings-dark-1000", { tab: "settings" });
  await capture("settings-en-light-754", { tab: "settings", lang: "en", mode: "light", host: 754 });
  await capture("settings-trust-dark-754", { tab: "settings", host: 754, after: trust });
  await capture("settings-light-360", { tab: "settings", mode: "light", width: 360 });
  await capture("settings-nokey-en-dark-420", { tab: "settings", lang: "en", width: 420, server: { sshKey: false } });
}
