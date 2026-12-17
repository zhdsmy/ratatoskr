import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { en } from "../src/i18n/en.ts";
import { zhCN } from "../src/i18n/zh-CN.ts";

const CJK = /[　-〿㐀-鿿＀-￯]/u;
// Language names are shown in their own language in both dictionaries.
const NATIVE_NAMES = new Set(["header.language.zhCN"]);
const placeholders = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

test("zh-CN and en have the same keys", () => {
  const zh = Object.keys(zhCN).sort();
  const enKeys = Object.keys(en).sort();
  assert.deepEqual(enKeys.filter((k) => !(k in zhCN)), [], "keys only in en");
  assert.deepEqual(zh.filter((k) => !(k in en)), [], "keys only in zh-CN");
});

test("both dictionaries use the same placeholders", () => {
  for (const key of Object.keys(zhCN)) {
    assert.deepEqual(placeholders(en[key]), placeholders(zhCN[key]), key);
  }
});

test("no CJK text in the English dictionary", () => {
  for (const [key, value] of Object.entries(en)) {
    if (NATIVE_NAMES.has(key)) continue;
    assert.doesNotMatch(value, CJK, key);
  }
});

test("no empty translations", () => {
  for (const [key, value] of Object.entries(zhCN)) assert.notEqual(value.trim(), "", `zh-CN ${key}`);
  for (const [key, value] of Object.entries(en)) assert.notEqual(value.trim(), "", `en ${key}`);
});

test("every contract code has a translation", () => {
  const issues = [
    "unsupported_schema", "required", "invalid_id", "duplicate_id", "duplicate_port", "invalid_name",
    "invalid_port", "invalid_interface", "invalid_server", "invalid_url", "invalid_lan_ip", "invalid_value",
    "invalid_template", "out_of_range", "too_long", "too_many", "unknown_channel",
    "unknown_app", "app_mode", "app_in_use", "invalid_stage", "no_default_channel",
    "duplicate_header", "duplicate_channel", "read_only", "duplicate_server", "secret_reenter",
    "secret_ambiguous",
  ];
  for (const code of issues) assert.ok(`issue.${code}` in zhCN, `issue.${code}`);
  const errors = [
    // Bridge (ui-rpc.md §2).
    "bridge_bad_request", "bridge_backend_missing", "bridge_crashed", "bridge_dbus", "bridge_io", "bridge_maintenance",
    "bridge_busy",
    // save, test_step, events (§3).
    "config_conflict", "version_required", "config_stale", "no_step", "needs_review", "disabled", "busy", "no_mapping",
    "state_unreadable",
    // The page's own: a write that timed out, a step test without a confirmed daemon start.
    "outcome_unknown", "status_unconfirmed",
    // Control socket (§10).
    "not_running", "unavailable", "permission", "timeout", "protocol", "io", "starting", "stopping",
    "bad_request", "too_large", "no_rule", "queue_failed", "reload_failed", "fw_failed",
    // import_lucky and plex_link.
    "lucky_timeout", "lucky_offline", "lucky_auth", "lucky_rejected", "lucky_http", "lucky_format",
    "link_superseded", "link_conflict", "link_expired", "invalid_config", "unlinked",
  ];
  for (const code of errors) assert.ok(`err.${code}` in zhCN, `err.${code}`);
  for (const code of ["watchdog_failed", "start_failed", "backend_missing", "stop_failed", "fw_clear_failed"]) {
    assert.ok(`toggle.${code}` in zhCN, `toggle.${code}`);
  }
  const reasons = [
    "review", "halted", "stale", "stopped", "prior_failed", "clock", "not_required", "sync_failed",
    "missing", "mismatch", "read_failed", "conflict", "invalid_target", "apply_failed",
    // Structured step results (ui-rpc §8 StepResult.reason).
    "verified", "switched", "sent", "partial", "failed", "shadowed", "persist_failed", "sending",
  ];
  for (const code of reasons) assert.ok(`reason.${code}` in zhCN, `reason.${code}`);
  // persist_failed on a notify step: it did not send (pipeline.rs), unlike on the DNAT step.
  assert.ok("reason.notify.persist_failed" in zhCN);
  for (const code of ["send_failed", "spawn_failed", "gone", "retargeted", "expired", "stale", "outbox_full", "not_eligible"]) {
    assert.ok(`delivery.code.${code}` in zhCN, `delivery.code.${code}`);
  }
  for (const kind of ["failure", "success", "up"]) assert.ok(`delivery.kind.${kind}` in zhCN, kind);
  for (const state of ["queued", "delivered", "partial", "failed", "merged", "skipped"]) {
    assert.ok(`delivery.state.${state}` in zhCN, state);
  }
  for (const reason of ["offline_deferred", "duplicate", "no_receipt", "not_eligible"]) {
    assert.ok(`delivery.reason.${reason}` in zhCN, reason);
  }
  for (const state of ["pending", "delivered", "failed"]) assert.ok(`delivery.channel.${state}` in zhCN, state);
  for (const kind of ["success", "failure", "down", "up", "auth"]) assert.ok(`notify.kind.${kind}` in zhCN, kind);
  for (const phase of ["starting", "running", "stopping"]) assert.ok(`daemon.phase.${phase}` in zhCN, phase);
  for (const name of ["daemon", "config", "wan", "clock", "tools", "forward", "vts", "port", "ssh", "dnat"]) {
    assert.ok(`check.${name}` in zhCN, `check.${name}`);
  }
  for (const phase of ["starting", "mapped", "failing", "conflict", "error"]) assert.ok(`phase.${phase}` in zhCN, phase);
  for (const kind of ["mapped", "changed", "resync", "retry", "drift", "repair", "test"]) {
    assert.ok(`event.${kind}` in zhCN, kind);
  }
  for (const cls of ["offline", "auth", "mismatch", "setup"]) assert.ok(`class.${cls}` in zhCN, cls);
  // app_check codes (ui-rpc.md §8).
  const appCodes = {
    reach: ["ok", "refused", "timeout", "dns", "error", "http_status", "bad_response"],
    tls: ["public", "pinned", "untrusted", "pin_mismatch", "plain_http"],
    auth: [
      "api_key", "bad_key", "login", "whitelist", "plex_tv", "unlinked", "no_server", "not_owner", "plextv_offline",
      "token", "allowed_network", "bad_credentials", "banned", "unauthorized", "dsm", "http_auth", "skipped",
    ],
    permission: ["ok", "not_admin", "forbidden"],
    port: ["ok"],
    random_port: ["ok", "on", "unknown"],
    upnp: ["ok", "on", "unknown"],
    manual_port: ["ok", "off"],
  };
  for (const [key, codes] of Object.entries(appCodes)) {
    assert.ok(`appcheck.key.${key}` in zhCN, `appcheck.key.${key}`);
    for (const code of codes) assert.ok(`check.${key}.${code}` in zhCN, `check.${key}.${code}`);
  }
});

test("every key built from a value exists", () => {
  const steps = {
    qbittorrent: ["webui", "apikey", "login", "whitelist", "random", "upnp", "port"],
    plex: ["server", "link", "network", "token", "manual", "port"],
    downloadstation: ["account", "password", "admin", "https", "port"],
  };
  const keys = [];
  for (const [type, list] of Object.entries(steps)) {
    keys.push(`apps.type.${type}`);
    for (const part of ["can", "who", "revoke"]) keys.push(`apps.perm.${type}.${part}`);
    for (const step of list) keys.push(`apps.guide.${type}.${step}`, `apps.guide.${type}.${step}Desc`);
  }
  for (const ev of ["success", "failure", "down", "up"]) keys.push(`notify.event.${ev}`, `notify.event.${ev}Desc`);
  for (const st of ["ok", "warn", "fail", "skip"]) keys.push(`appcheck.status.${st}`);
  for (const unit of ["s", "m", "h", "d"]) keys.push(`dur.${unit}`);
  for (const [type, auths] of Object.entries({
    qbittorrent: ["api_key", "login", "whitelist"],
    plex: ["plex_tv", "network", "token"],
    downloadstation: ["login"],
  })) {
    for (const auth of auths) if (type !== "downloadstation") keys.push(`conn.auth.${auth}`);
  }
  for (const type of ["notify", "http", "gist", "ssh", "script", "app", "dnat"]) keys.push(`step.type.${type}`);
  for (const stage of ["sync", "publish", "notify"]) keys.push(`stage.${stage}`, `stage.${stage}Desc`);
  for (const mode of ["none", "fixed", "follow"]) {
    keys.push(`dnat.mode.${mode}`, `rule.dnat.${mode}Desc`, `rule.between.${mode}`);
  }
  for (const type of ["http", "gist", "ssh", "script", "app"]) keys.push(`rule.effect.${type}`);
  for (const stage of ["sync", "publish"]) keys.push(`step.stage.${stage}`);
  for (const mode of ["default", "off"]) keys.push(`events.alerts.${mode}`);
  for (const kind of ["explicit", "inherited", "alerts", "alertsDefault"]) keys.push(`ref.kind.${kind}`);
  for (const state of ["disabled", "review"]) keys.push(`ref.state.${state}`);
  // Run summary codes (core/format.ts runSummary).
  const linkage = ["running", "blocked", "none", "failed", "staleFailed", "review", "skipped", "legacy", "ok", "staleOk"];
  for (const code of linkage) keys.push(`summary.linkage.${code}`, `summary.badge.${code}`);
  for (const code of ["queued", "failed", "partial", "review"]) keys.push(`summary.badge.notice.${code}`);
  for (const kind of ["delivered", "failed", "queued", "review"]) keys.push(`summary.count.${kind}`);
  keys.push("test.conflict", "test.conflictDesc", "channel.webhook.testWarn");
  for (const conflict of ["self", "external"]) keys.push(`conflict.${conflict}`);
  for (const source of ["api", "tcp"]) keys.push(`apps.source.${source}`);
  const mapping = ["unknown", "offline", "none", "disabled", "mapped", "starting", "down", "failing", "conflict", "error"];
  for (const code of mapping) keys.push(zhCN[`summary.mapping.${code}`] ? `summary.mapping.${code}` : `phase.${code}`);
  for (const phase of ["conflict", "error"]) keys.push(`phase.${phase}Title`);
  for (const mode of ["global", "custom", "off"]) keys.push(`rule.alerts.${mode}`);
  assert.deepEqual(keys.filter((k) => !(k in zhCN)), []);
});

async function sources(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await sources(path)));
    else if (/\.tsx?$/.test(entry.name) && !path.includes("i18n")) out.push(path);
  }
  return out;
}

test("every literal key used in the source exists", async () => {
  const missing = [];
  const root = new URL("../src/", import.meta.url).pathname;
  for (const file of await sources(root)) {
    const text = await readFile(file, "utf8");
    for (const m of text.matchAll(/\bt\(\s*"([a-zA-Z0-9_.]+)"/g)) {
      if (!(m[1] in zhCN)) missing.push(`${file.slice(root.length)}: ${m[1]}`);
    }
    // No hard-coded CJK outside the dictionaries (comments excluded). main.tsx
    // holds the bilingual messages shown before React and the dictionaries load.
    if (file.endsWith("main.tsx")) continue;
    const code = text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    assert.doesNotMatch(code, CJK, `CJK literal in ${file.slice(root.length)}`);
  }
  assert.deepEqual(missing, []);
});
