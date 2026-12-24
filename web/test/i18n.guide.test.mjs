// Keys the add wizard, the apps and the diagnostics builds from a value at run time. A literal t("…") is checked
// by i18n.test.mjs; a key put together from a value is only found here.
import assert from "node:assert/strict";
import { test } from "node:test";
import { zhCN } from "../src/i18n/zh-CN.ts";

test("every key built from a value exists (guide)", () => {
  const steps = {
    qbittorrent: ["webui", "apikey", "login", "whitelist", "random", "upnp", "port"],
    plex: ["server", "link", "network", "token", "manual", "port"],
    downloadstation: ["account", "password", "admin", "https", "port"],
  };
  const keys = [];
  for (const [type, list] of Object.entries(steps)) {
    keys.push(`apps.type.${type}`, `wizard.${type}`);
    for (const part of ["can", "who", "revoke"]) keys.push(`apps.perm.${type}.${part}`);
    for (const step of list) keys.push(`apps.guide.${type}.${step}`, `apps.guide.${type}.${step}Desc`);
  }
  for (const st of ["ok", "warn", "fail", "skip"]) keys.push(`appcheck.status.${st}`);
  for (const [type, auths] of Object.entries({
    qbittorrent: ["api_key", "login", "whitelist"],
    plex: ["plex_tv", "network", "token"],
    downloadstation: ["login"],
  })) {
    for (const auth of auths) if (type !== "downloadstation") keys.push(`conn.auth.${auth}`);
  }
  for (const source of ["api", "tcp"]) keys.push(`apps.source.${source}`);
  // The network test: a verdict (core/net.ts) with what to do next, and the protocols.
  for (const verdict of ["yes", "no", "unknown"]) keys.push(`net.${verdict}`, `net.${verdict}Desc`);
  for (const proto of ["tcp", "udp"]) keys.push(`net.${proto}`);
  // What `doctor` checks (diag.rs).
  for (const name of ["daemon", "config", "wan", "clock", "tools", "forward", "dnat", "vts", "port", "ssh", "state"]) keys.push(`check.${name}`);
  assert.deepEqual(keys.filter((k) => !(k in zhCN)), []);
});
