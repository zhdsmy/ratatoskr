// Adapted from bifrost (MIT): web/preview/server.mjs.
// Preview server with a fake bridge for every target in docs/dev/ui-rpc.md.
// All data is fake: LAN 192.168.77.x, public 203.0.113.0/24, ports 41000–41010.
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { endpoint, KEEPALIVE_PORT, restartedRules, splitHostPort, STUN_PORT } from "../src/core/config.ts";

const pluginDir = new URL("../../plugin/ratatoskr/", import.meta.url);
const VERSION = readFileSync(new URL("version", pluginDir), "utf8").trim();
const staticFiles = new Map([
  ["/res/icon-ratatoskr.png", ["image/png", new URL("res/icon-ratatoskr.png", pluginDir)]],
  ["/index_style.css", ["text/css", new URL("./shell.css", import.meta.url)]],
  ["/state.js", ["text/javascript", new URL("./shell.js", import.meta.url)]],
]);
const emptyAssets = new Map([
  ...["/js/jquery.js", "/help.js", "/general.js", "/popup.js", "/res/softcenter.js"].map((p) => [p, "text/javascript"]),
  ...["/form_style.css", "/css/element.css", "/res/softcenter.css"].map((p) => [p, "text/css"]),
  ["/images/favicon.png", "image/png"],
]);

const ASYNC_TARGETS = new Set(["test_step", "doctor", "nat_check", "ssh_trust", "import_lucky", "test_channel", "app_check", "plex_link"]);
const LAN_IP = "192.168.77.1";
// lan.rs order: online first, then named, then by address.
const LAN_HOSTS = [
  { ip: "192.168.77.10", name: "NAS", online: true },
  { ip: "192.168.77.20", name: "客厅电视盒子", online: true },
  { ip: "192.168.77.40", name: "游戏主机", online: true },
  { ip: "192.168.77.55", name: "", online: true },
  { ip: "192.168.77.30", name: "书房打印机", online: false },
];
const PUBLIC_IP = "203.0.113.45";
const DEFAULT_STUN = [
  "stun.example.net:3478",
  "stun1.example.net:3478",
  "stun2.example.net:19302",
  "stun.example.org:3478",
  "stun1.example.org:3478",
  "stun.example.com:3478",
  "stun1.example.com:3478",
  "stun2.example.com:3478",
];
const DEFAULT_KEEPALIVE = ["www.example.com", "www.example.org"];

const SAFE = ["rule", "proto", "local_port", "ip", "port", "addr", "old_ip", "old_port", "old_addr", "event", "time", "target_port"];
const TEXT = ["name", "target"];
const OUTCOME = ["result", "ok", "headline", "note", "down_for", "error"];
const TEMPLATE_VARS = {
  notify: [...SAFE, ...TEXT, ...OUTCOME, "is_test"],
  url: [...SAFE, ...TEXT],
  text: [...SAFE, ...TEXT],
  gist: [...SAFE, ...TEXT, "secret"],
  shell: [...SAFE],
};

// Built-in global notification templates (the backend ships the same).
const TEMPLATES = {
  success: { title: "{{name}} {{headline}}", body: "公网地址：{{addr}}\n原地址：{{old_addr}}\n转发到：{{target}}\n中断时长：{{down_for}}\n{{note}}\n{{result}}" },
  failure: { title: "{{name}} 同步失败", body: "公网地址：{{addr}}\n{{error}}\n{{result}}\n{{note}}" },
  down: { title: "{{name}} 穿透中断", body: "已中断 {{down_for}}\n上次的公网地址：{{addr}}\n原因：{{error}}" },
  up: { title: "{{name}} 穿透已恢复", body: "公网地址：{{addr}}\n中断时长：{{down_for}}" },
};
const APP_INTERVAL = { qbittorrent: 600, plex: 600, downloadstation: 1800 };
const emptyTemplates = () => Object.fromEntries(Object.keys(TEMPLATES).map((k) => [k, { title: "", body: "" }]));

const step = (fields) => ({
  enabled: true,
  stop_on_failure: false,
  retries: 2,
  timeout: 20,
  review: false,
  ...fields,
});

// Long names for layout tests: every field at its 64-character limit.
const LONG = {
  rule: "qBittorrent 客厅下载机（NAS 上的长名称规则，用来检查换行、复制按钮和端口不被截断）",
  step: "把 qBittorrent 的监听端口改成新的公网端口，并在改完之后回读确认（长名称）",
  channel: "Bark 手机（客厅和卧室两台设备共用的一个很长很长的通知方式名称）",
};

function sampleConfig(long = false) {
  return {
    schema: 2,
    general: { wan_interface: "", stun_servers: [...DEFAULT_STUN], keepalive_hosts: [...DEFAULT_KEEPALIVE], validate: true },
    notify: {
      channels: ["bark"],
      failure: true, down: true, up: true,
      down_after: 300,
      templates: { ...emptyTemplates(), failure: { title: "", body: "公网地址：{{addr}}\n{{result}}\n{{note}}\n请检查 NAS" } },
    },
    apps: [
      { id: "qb", name: "qBittorrent", type: "qbittorrent", url: "http://192.168.77.10:8080", api_key: "qbt_previewkey", username: "", password: "", interval: 600 },
      { id: "plex", name: "Plex", type: "plex", url: "http://192.168.77.20:32400", token: "", device_key: "", interval: 600 },
      { id: "ds", name: "Download Station", type: "downloadstation", url: "https://192.168.77.20:5001", username: "ratatoskr", password: "preview-ds-pass", tls_name: "", fingerprint: "", interval: 1800 },
    ],
    channels: [
      { id: "bark", name: long ? LONG.channel : "Bark 手机", type: "bark", server: "https://api.day.app", key: "preview-bark-key", group: "ratatoskr", sound: "", level: "timeSensitive", copy: "", icon: "" },
      { id: "tg", name: "Telegram", type: "telegram", api: "https://api.telegram.org", token: "preview-tg-token", chat_id: "100200300" },
    ],
    rules: [
      {
        id: "qb", name: long ? LONG.rule : "qBittorrent", enabled: true, proto: "tcp", local_port: 41001, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "follow", host: "192.168.77.10", port: 0 },
        note: "", alerts: { mode: "global", channels: [] },
        steps: [
          step({
            id: "qb-port", name: long ? LONG.step : "更新 qB 监听端口", type: "http", stage: "sync", method: "POST",
            url: "http://192.168.77.10:8080/api/v2/app/setPreferences",
            headers: [{ name: "Cookie", value: "SID=preview", secret: true }],
            body: 'json={"listen_port":{{port}}}', expect: "",
          }),
          step({ id: "notify", name: "", type: "notify", stage: "notify", channel: "", title: "", body: "" }),
        ],
      },
      {
        id: "plex", name: "Plex", enabled: true, proto: "tcp", local_port: 41002, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "fixed", host: "192.168.77.20", port: 32400 },
        note: "请手动更新 Ponte 外部端口", alerts: { mode: "custom", channels: ["tg"] },
        steps: [
          step({ id: "publish", name: "同步 Plex 公开端口", type: "app", stage: "publish", app: "plex", stop_on_failure: true }),
          step({ id: "gist", name: "发布到 Gist", type: "gist", stage: "publish", gist_id: "0123456789abcdef", token: "preview-gist-token", file: "plex.txt", content: "{{addr}}", secret: "" }),
          step({ id: "nas", name: "同步到 NAS", type: "ssh", stage: "publish", host: "192.168.77.20", port: 22, user: "admin", command: "/usr/local/bin/plex-port {{port}}" }),
        ],
      },
      {
        id: "game", name: "游戏主机", enabled: false, proto: "udp", local_port: 41005, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "follow", host: "192.168.77.30", port: 0 },
        note: "", alerts: { mode: "off", channels: [] },
        steps: [],
      },
    ],
  };
}

// ---- secrets (ui-rpc §4) ------------------------------------------------

/** `scheme://host[:port]` of a URL or template, lowercase: the text up to the path (config.rs `origin`). */
export function origin(url) {
  const lower = url.trim().toLowerCase();
  const at = lower.indexOf("://");
  const [scheme, rest] = at < 0 ? ["", lower] : [lower.slice(0, at), lower.slice(at + 3)];
  const end = rest.search(/[/?#]/);
  return `${scheme}://${end < 0 ? rest : rest.slice(0, end)}`;
}

/**
 * Secret slots: [path, object, field, dotted issue path, binding, header
 * position, owner]. The binding is the entity type and the endpoint the
 * secret goes to; a blank secret keeps its value only under the same
 * binding (ui-rpc §4, config.rs `slots` and `merge_secrets`).
 */
export function secretSlots(cfg) {
  const out = [];
  const one = (base, at, obj, field, bind) => out.push([`${base}/${field}`, obj, field, `${at}.${field}`, bind, undefined, base]);
  const headers = (base, at, list, bind) =>
    list.forEach((h, k) => h.secret && out.push([`${base}/headers/${h.name}`, h, "value", `${at}.headers.${k}.value`, bind, k, base]));
  cfg.channels.forEach((ch, i) => {
    const base = `channels/${ch.id}`;
    const at = `channels.${i}`;
    if (ch.type === "bark") one(base, at, ch, "key", `bark|${origin(ch.server)}`);
    if (ch.type === "telegram") one(base, at, ch, "token", `telegram|${origin(ch.api)}`);
    if (ch.type === "webhook") {
      // The URL is the secret itself; the headers go to its origin.
      one(base, at, ch, "url", "webhook");
      headers(base, at, ch.headers, `webhook|${origin(ch.url)}`);
    }
  });
  cfg.apps.forEach((app, i) => {
    const base = `apps/${app.id}`;
    const at = `apps.${i}`;
    const to = `${app.type}|${origin(app.url)}`;
    if (app.type === "qbittorrent") {
      one(base, at, app, "api_key", to);
      one(base, at, app, "password", `${to}|${app.username}`);
    }
    if (app.type === "downloadstation") one(base, at, app, "password", `${to}|${app.username}`);
    if (app.type === "plex") {
      one(base, at, app, "token", to);
      // Signs requests to plex.tv only.
      one(base, at, app, "device_key", "plex|plex.tv");
    }
  });
  cfg.rules.forEach((rule, i) => {
    rule.steps.forEach((a, j) => {
      const base = `rules/${rule.id}/steps/${a.id}`;
      const at = `rules.${i}.steps.${j}`;
      const gist = `gist|${a.gist_id}|${a.file}`;
      if (a.type === "gist") {
        one(base, at, a, "token", gist);
        one(base, at, a, "secret", gist);
      }
      if (a.type === "http") headers(base, at, a.headers, `http|${origin(a.url)}`);
    });
  });
  return out;
}

const clone = (v) => structuredClone(v);

/** Every script step: path, stored size and review state (ui-rpc §3 load `scripts`). */
function scripts(cfg) {
  return cfg.rules.flatMap((r) =>
    r.steps.filter((a) => a.type === "script").map((a) => ({ path: `rules/${r.id}/steps/${a.id}/script`, size: Buffer.byteLength(a.script), review: a.review })));
}

/** Scripts the page gets blank: every one with a text, reviewed or not (ui-rpc §3 load `redacted`). */
function redacted(cfg) {
  return scripts(cfg).filter((x) => x.size > 0).map((x) => x.path);
}

export function forUi(cfg) {
  const copy = clone(cfg);
  for (const [, obj, key] of secretSlots(copy)) obj[key] = "";
  for (const a of copy.rules.flatMap((r) => r.steps)) if (a.type === "script") a.script = "";
  return copy;
}

function savedPaths(cfg) {
  return secretSlots(cfg).filter(([, obj, key]) => obj[key] !== "").map(([path]) => path);
}

/**
 * Puts stored secrets back into a config from the page (config.rs
 * `merge_secrets`). A blank secret keeps its value only when it is not
 * cleared, its entity is not `fresh`, and its binding is the same; another
 * endpoint of the same type is `secret_reenter`. Secret header rows follow
 * the page's word: in `keep` they keep the value stored under their name
 * (`secret_reenter` when none is, or the origin changed); in `fresh` they
 * keep nothing; in neither with a value under their name they are
 * `secret_ambiguous`; renamed in place they are `secret_reenter`. A blank
 * script keeps its text unless cleared or its step is fresh.
 */
export function mergeSecrets(next, old, { clear = [], fresh = [], keep = [], renamed = [] } = {}) {
  const isFresh = (owner) => fresh.some((f) => owner === f || owner.startsWith(`${f}/`));
  const stored = new Map(secretSlots(old).filter(([, obj, key]) => obj[key] !== "").map(([path, obj, key, , bind, pos]) => [path, { value: obj[key], bind, pos }]));
  const oldHeaders = new Set([...stored].filter(([, k]) => k.pos !== undefined).map(([path]) => path.split("/headers/")[0]));
  const type = (bind) => bind.split("|")[0];
  const issues = [];
  // Headers last: a webhook header is bound to the URL, itself a kept secret.
  for (const headers of [false, true]) {
    for (const [path, obj, key, at, bind, pos, owner] of secretSlots(next)) {
      if ((pos !== undefined) !== headers || obj[key] !== "" || clear.includes(path) || isFresh(owner)) continue;
      const kept = stored.get(path);
      if (headers) {
        if (renamed.includes(path)) {
          issues.push({ path: at, code: "secret_reenter" });
          continue;
        }
        if (fresh.includes(path)) continue;
        if (keep.includes(path)) {
          if (kept?.bind === bind) obj[key] = kept.value;
          else issues.push({ path: at, code: "secret_reenter" });
          continue;
        }
        if (kept) {
          issues.push({ path: at, code: "secret_ambiguous" });
          continue;
        }
      }
      if (kept?.bind === bind) obj[key] = kept.value;
      else if (kept && type(kept.bind) === type(bind)) issues.push({ path: at, code: "secret_reenter" });
      else if (!kept && pos !== undefined && oldHeaders.has(owner)) {
        issues.push({ path: at, code: "secret_reenter" });
      }
    }
  }
  const hidden = redacted(old);
  for (const rule of next.rules) {
    for (const a of rule.steps) {
      const path = `rules/${rule.id}/steps/${a.id}/script`;
      if (a.type !== "script" || a.script || !hidden.includes(path) || isFresh(`rules/${rule.id}/steps/${a.id}`) || clear.includes(path)) continue;
      a.script = old.rules.find((r) => r.id === rule.id).steps.find((s) => s.id === a.id).script;
    }
  }
  return issues;
}

/** Text with every stored secret masked longest first (config.rs `scrub`). */
export function scrub(text, cfg) {
  const values = secretSlots(cfg).map(([, obj, key]) => obj[key]).filter((v) => v.length > 0).sort((a, b) => Buffer.byteLength(b) - Buffer.byteLength(a));
  return values.reduce((out, v) => out.split(v).join("***"), text);
}

/** Input fields each target accepts; the backend rejects any other (ui-rpc §2). */
const INPUT_FIELDS = {
  save: ["config", "clear", "fresh", "keep", "renamed", "base_version"],
  probe: ["rule"], resync: ["rule"], events: ["rule"], logs: ["lines"],
  test_step: ["rule", "step", "config_version"], inspect_step: ["rule", "step"], test_channel: ["channel", "config_version"], app_check: ["app"], plex_link: ["app"],
  nat_check: ["proto", "port"], ssh_keygen: ["force"], ssh_import: ["key_b64", "key"],
  ssh_trust: ["target", "port", "fingerprint"], import_lucky: ["url", "token", "json", "include_scripts"], ui: ["lang", "mode"],
};
// During an install only these run (ui-rpc §3 "安装期间").
const READ_ONLY = new Set(["load", "status", "logs", "events", "doctor"]);

// ---- validation (port of config.rs validate) ----------------------------

const METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE"];
const validId = (s) => /^[a-z0-9_-]{1,32}$/.test(s);
const validName = (s) => [...s].length <= 64 && !/[\u0000-\u001f\u007f"\\{}<>`$]/.test(s);
const validHostname = (h) => h.length <= 253 && /^[A-Za-z0-9.-]*$/.test(h);
const validIfname = (s) => s.length > 0 && s.length <= 15 && /^[A-Za-z0-9._-]+$/.test(s);
const validUrl = (s) => /^https?:\/\//.test(s) && !/\s/.test(s) && s.length <= 2048;
const validHeaderName = (s) => /^[A-Za-z0-9_-]+$/.test(s);

const validHostPort = (s) => {
  const hp = splitHostPort(s, 1);
  return hp !== null && validHostname(hp[0]);
};

function validLanIpv4(s) {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(s);
  if (!m) return false;
  const [a, b] = [Number(m[1]), Number(m[2])];
  if (m.slice(1).some((x) => Number(x) > 255 || (x.length > 1 && x.startsWith("0")))) return false;
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
}

function templateOk(text, ctx) {
  const allowed = TEMPLATE_VARS[ctx];
  let rest = text;
  for (;;) {
    const open = rest.indexOf("{{");
    if (open < 0) return !rest.includes("}}");
    if (rest.slice(0, open).includes("}}")) return false;
    const close = rest.indexOf("}}", open);
    if (close < 0) return false;
    if (!allowed.includes(rest.slice(open + 2, close).trim())) return false;
    rest = rest.slice(close + 2);
  }
}

export function validate(cfg) {
  const issues = [];
  const push = (path, code) => issues.push({ path, code });
  const tpl = (path, text, ctx) => templateOk(text, ctx) || push(path, "invalid_template");
  // One endpoint counts once: case, a final dot and the default port aside (config.rs servers).
  const servers = (path, list, port) => {
    if (list.length > 32) push(path, "too_many");
    const seen = [];
    list.forEach((s, i) => {
      const key = validHostPort(s) ? endpoint(s, port) : null;
      if (key === null) push(`${path}.${i}`, "invalid_server");
      else if (seen.includes(key)) push(`${path}.${i}`, "duplicate_server");
      else seen.push(key);
    });
  };
  const headers = (p, list) =>
    list.forEach((h, i) => {
      if (!validHeaderName(h.name)) push(`${p}.${i}.name`, "invalid_value");
      if (/[\r\n]/.test(h.value)) push(`${p}.${i}.value`, "invalid_value");
      tpl(`${p}.${i}.value`, h.value, "text");
    });

  if (cfg.schema !== 2) push("schema", "unsupported_schema");
  const g = cfg.general;
  if (g.wan_interface && !validIfname(g.wan_interface)) push("general.wan_interface", "invalid_interface");
  if (g.stun_servers.length === 0) push("general.stun_servers", "required");
  servers("general.stun_servers", g.stun_servers, STUN_PORT);
  servers("general.keepalive_hosts", g.keepalive_hosts, KEEPALIVE_PORT);

  const n = cfg.notify;
  n.channels.forEach((c, i) => cfg.channels.some((ch) => ch.id === c) || push(`notify.channels.${i}`, "unknown_channel"));
  if (!(n.down_after >= 60 && n.down_after <= 86400)) push("notify.down_after", "out_of_range");
  for (const [ev, tp] of Object.entries(n.templates)) {
    tpl(`notify.templates.${ev}.title`, tp.title, "notify");
    tpl(`notify.templates.${ev}.body`, tp.body, "notify");
  }

  const appIds = new Set();
  cfg.apps.forEach((app, i) => {
    const p = `apps.${i}`;
    if (!validId(app.id)) push(`${p}.id`, "invalid_id");
    else if (appIds.has(app.id)) push(`${p}.id`, "duplicate_id");
    appIds.add(app.id);
    if (!validName(app.name)) push(`${p}.name`, "invalid_name");
    if (!/^https?:\/\/[^/\s?#]+$/.test(app.url)) push(`${p}.url`, "invalid_url");
    if (app.interval !== 0 && !(app.interval >= 60 && app.interval <= 86400)) push(`${p}.interval`, "out_of_range");
    if (app.type === "downloadstation") {
      if (!app.username) push(`${p}.username`, "required");
      if (!app.password) push(`${p}.password`, "required");
      if (app.fingerprint && !/^[0-9a-f]{64}$/.test(app.fingerprint)) push(`${p}.fingerprint`, "invalid_value");
    }
    if (app.type === "qbittorrent" && !app.api_key && app.username && !app.password) push(`${p}.password`, "required");
  });
  const appUser = new Map();

  const chIds = new Set();
  cfg.channels.forEach((ch, i) => {
    const p = `channels.${i}`;
    if (!validId(ch.id)) push(`${p}.id`, "invalid_id");
    else if (chIds.has(ch.id)) push(`${p}.id`, "duplicate_id");
    chIds.add(ch.id);
    if (!validName(ch.name)) push(`${p}.name`, "invalid_name");
    if (ch.type === "bark") {
      if (!validUrl(ch.server)) push(`${p}.server`, "invalid_url");
      if (!ch.key) push(`${p}.key`, "required");
      if (!["", "active", "timeSensitive", "passive", "critical"].includes(ch.level)) push(`${p}.level`, "invalid_value");
      tpl(`${p}.copy`, ch.copy, "notify");
      if (ch.icon && !validUrl(ch.icon)) push(`${p}.icon`, "invalid_url");
    } else if (ch.type === "telegram") {
      if (!validUrl(ch.api)) push(`${p}.api`, "invalid_url");
      if (!ch.token) push(`${p}.token`, "required");
      if (!ch.chat_id) push(`${p}.chat_id`, "required");
    } else if (ch.type === "webhook") {
      if (!validUrl(ch.url)) push(`${p}.url`, "invalid_url");
      if (!METHODS.includes(ch.method)) push(`${p}.method`, "invalid_value");
      headers(`${p}.headers`, ch.headers);
      if (ch.body.trim()) tpl(`${p}.body`, ch.body, "notify");
    }
  });

  const ruleIds = new Set();
  const ports = new Set();
  cfg.rules.forEach((rule, i) => {
    const p = `rules.${i}`;
    if (!validId(rule.id)) push(`${p}.id`, "invalid_id");
    else if (ruleIds.has(rule.id)) push(`${p}.id`, "duplicate_id");
    ruleIds.add(rule.id);
    const portKey = `${rule.proto}/${rule.local_port}`;
    if (rule.enabled && ports.has(portKey)) push(`${p}.local_port`, "duplicate_port");
    if (rule.enabled) ports.add(portKey);
    if (!validName(rule.name)) push(`${p}.name`, "invalid_name");
    if ([...rule.note].length > 200) push(`${p}.note`, "too_long");
    else if (/[\u0000-\u001f\u007f]/.test(rule.note)) push(`${p}.note`, "invalid_value");
    if (!(rule.local_port >= 1 && rule.local_port <= 65535)) push(`${p}.local_port`, "invalid_port");
    if (rule.interface && !validIfname(rule.interface)) push(`${p}.interface`, "invalid_interface");
    servers(`${p}.stun_servers`, rule.stun_servers, STUN_PORT);
    servers(`${p}.keepalive_hosts`, rule.keepalive_hosts, KEEPALIVE_PORT);
    for (const [field, lo, hi] of [["keepalive_interval", 1, 3600], ["probe_interval", 30, 86400], ["timeout", 1, 30], ["retry_interval", 1, 3600]]) {
      if (!(rule[field] >= lo && rule[field] <= hi)) push(`${p}.${field}`, "out_of_range");
    }
    if (rule.dnat.mode !== "none") {
      if (!validLanIpv4(rule.dnat.host)) push(`${p}.dnat.host`, "invalid_lan_ip");
      if (rule.dnat.mode === "fixed" && !rule.dnat.port) push(`${p}.dnat.port`, "invalid_port");
    }
    if (rule.alerts.mode === "custom") {
      if (rule.alerts.channels.length === 0) push(`${p}.alerts.channels`, "required");
      rule.alerts.channels.forEach((c, k) => cfg.channels.some((ch) => ch.id === c) || push(`${p}.alerts.channels.${k}`, "unknown_channel"));
    }
    const stepIds = new Set();
    rule.steps.forEach((a, j) => {
      const ap = `${p}.steps.${j}`;
      if (!validId(a.id)) push(`${ap}.id`, "invalid_id");
      else if (stepIds.has(a.id)) push(`${ap}.id`, "duplicate_id");
      stepIds.add(a.id);
      if (!validName(a.name)) push(`${ap}.name`, "invalid_name");
      if (a.retries > 5) push(`${ap}.retries`, "out_of_range");
      if (!(a.timeout >= 1 && a.timeout <= 300)) push(`${ap}.timeout`, "out_of_range");
      if (!stageOk(a, cfg)) push(`${ap}.stage`, "invalid_stage");
      if (a.type === "notify") {
        if (!a.channel) {
          if (cfg.notify.channels.length === 0) push(`${ap}.channel`, "no_default_channel");
        } else if (!cfg.channels.some((c) => c.id === a.channel)) push(`${ap}.channel`, "unknown_channel");
        tpl(`${ap}.title`, a.title, "notify");
        tpl(`${ap}.body`, a.body, "notify");
      } else if (a.type === "http") {
        if (!METHODS.includes(a.method)) push(`${ap}.method`, "invalid_value");
        if (!validUrl(a.url)) push(`${ap}.url`, "invalid_url");
        tpl(`${ap}.url`, a.url, "url");
        headers(`${ap}.headers`, a.headers);
        tpl(`${ap}.body`, a.body, "text");
      } else if (a.type === "gist") {
        if (!/^[A-Za-z0-9]+$/.test(a.gist_id)) push(`${ap}.gist_id`, "invalid_value");
        if (!a.token) push(`${ap}.token`, "required");
        if (!a.file || a.file.includes("/")) push(`${ap}.file`, "invalid_value");
        tpl(`${ap}.content`, a.content, "gist");
        if (!a.secret && /\{\{\s*secret\s*\}\}/.test(a.content)) push(`${ap}.secret`, "required");
        if (a.secret.length > 4096 || /[\r\n]/.test(a.secret)) push(`${ap}.secret`, "invalid_value");
      } else if (a.type === "ssh") {
        if (!a.host || !validHostname(a.host)) push(`${ap}.host`, "invalid_value");
        if (!a.port) push(`${ap}.port`, "invalid_port");
        if (!/^[A-Za-z0-9._-]+$/.test(a.user)) push(`${ap}.user`, "invalid_value");
        if (!a.command.trim()) push(`${ap}.command`, "required");
        tpl(`${ap}.command`, a.command, "shell");
      } else if (a.type === "app") {
        const app = cfg.apps.find((x) => x.id === a.app);
        if (!app) push(`${ap}.app`, "unknown_app");
        else {
          const want = app.type === "plex" ? "fixed" : "follow";
          if (rule.dnat.mode !== want) push(`${p}.dnat.mode`, "app_mode");
          if (rule.enabled && a.enabled) {
            if (appUser.has(app.id) && appUser.get(app.id) !== rule.id) push(`${ap}.app`, "app_in_use");
            appUser.set(app.id, rule.id);
          }
        }
      } else if (a.type === "script") {
        if (!a.script.trim()) push(`${ap}.script`, "required");
        if (Buffer.byteLength(a.script) > 64 * 1024) push(`${ap}.script`, "too_long");
      }
    });
  });
  return issues;
}

/** Built-in steps have a fixed stage; custom steps are sync or publish. */
function stageOk(a, cfg) {
  if (a.type === "notify") return a.stage === "notify";
  if (a.type === "gist") return a.stage === "publish";
  if (a.type === "app") {
    const app = cfg.apps.find((x) => x.id === a.app);
    return !app || a.stage === (app.type === "plex" ? "publish" : "sync");
  }
  return a.stage === "sync" || a.stage === "publish";
}

// ---- server ---------------------------------------------------------------

class BackendError extends Error {
  constructor(message, code) {
    super(message);
    this.code = code;
  }
}

function fakeKey(seed) {
  let s = "";
  let x = seed;
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  for (let i = 0; i < 43; i++) {
    x = (x * 1103515245 + 12345) % 2147483648;
    s += alphabet[x % alphabet.length];
  }
  return s;
}

export function createPreviewServer({
  // ---- The whole page ----
  lang = "",
  mode = "",
  asyncStepMs = 700,
  loginExpires = false,
  // Install or uninstall in progress: write targets fail with bridge_maintenance.
  maintenance = false,
  // Names at their length limit, for layout tests.
  longData = false,
  // A new install: no rules, app connections or channels. It does not turn the
  // plugin off; pass `enabled: false` too for the state right after an install.
  fresh = false,
  // Tests: sees every uploaded request body.
  onUpload,
  // Tests: called when test_step or test_channel actually runs, with (target, input).
  onRun,
  pageFile = new URL("../dist/Module_ratatoskr.asp", import.meta.url),
  resources = new URL("../dist/res/", import.meta.url),

  // ---- The status, the rules and their steps ----
  enabled: initialEnabled = process.env.RATATOSKR_STATE !== "disabled",
  running: initialRunning = !["disabled", "stopped"].includes(process.env.RATATOSKR_STATE ?? ""),
  // A failing rule, a failed channel, and a PREROUTING rule that may catch some traffic (fw.ok stays true).
  warning = process.env.RATATOSKR_STATE === "warning",
  // A PREROUTING rule above the jump catches the follow rule's traffic: its DNAT step fails (fw.ok false).
  shadowed = process.env.RATATOSKR_STATE === "shadowed",
  // `enable`/`disable` report this failure code (ui-rpc §3).
  toggleFail = "",
  // `enable`/`disable` cannot take the lifecycle lock: bridge_busy.
  lifeBusy = false,
  // test_step answers config_stale this many times first (the daemon has not loaded the file yet).
  staleTests = 0,
  // Laid over what `status` reports, for states no other option has: top-level fields, `fw`, `persist`, and `rules` by ID.
  statusPatch = {},

  // ---- The apps, the devices and the diagnostics ----
  // What `lan_hosts` lists; an empty list is a router that knows no device, null a backend without the target.
  lanHosts = LAN_HOSTS,
  // The mapping `nat_check` finds: "independent", "dependent", "unknown", or "error" when the test fails; { tcp, udp } for one each.
  nat = "independent",
  // `doctor` finds no problem.
  healthy = false,

  // ---- The notifications and the settings ----
  // A custom Webhook channel among the default channels; its body has no {{is_test}}.
  webhook = false,
  sshKey = true,
} = {}) {
  const nowSec = () => Math.floor(Date.now() / 1000);
  const started = nowSec() - 3 * 3600 - 17 * 60;
  let config = sampleConfig(longData);
  if (fresh) {
    config.rules = [];
    config.apps = [];
    config.channels = [];
    config.notify.channels = [];
  }
  if (webhook || webhook === "") {
    config.channels.push({
      id: "hook", name: "Webhook", type: "webhook", url: "https://hooks.example.com/ratatoskr/preview-hook", method: "POST",
      headers: [{ name: "X-Tenant", value: "home", secret: false }, { name: "Authorization", value: "Bearer preview-webhook-auth", secret: true }],
      body: typeof webhook === "string" ? webhook : '{"text":"{{name}} {{headline}} {{addr}}"}',
    });
    config.notify.channels.push("hook");
  }
  // Opaque "<n>-<16 hex>" (config.rev): every write gets a new one, even with the same content.
  let rev = 0;
  let version = "";
  const wrote = () => {
    rev += 1;
    version = `${rev}-${createHash("sha256").update(`${rev}:${JSON.stringify(config)}`).digest("hex").slice(0, 16)}`;
  };
  wrote();
  const configVersion = () => version;
  const bootId = `preview-${started}`;
  let snapshotSeq = 0;
  let eventSeq = 0;
  // What the newest mapping report caused, by rule (RuleStatus.trigger).
  const triggers = new Map();
  let enabled = initialEnabled;
  let running = initialEnabled && initialRunning;
  const ui = { lang, mode };
  let pubkey = sshKey ? `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(7)} ratatoskr@router` : null;
  let fwChecked = nowSec() - 12;
  let nextPort = 41006;
  const uploads = new Map();
  const results = new Map();
  const timers = new Set();
  const mappings = new Map();
  const events = new Map();
  const busy = new Set();
  // Bumped whenever a rule's history changes (RuleStatus.history_rev).
  const historyRev = new Map();
  // STUN sessions: number and end of the "starting" phase, by rule.
  const sessions = new Map();
  const startingUntil = new Map();
  let sessionSeq = 0;
  // Connections paused by an auth failure; a passing check resumes them.
  const paused = new Map([["ds", { reason: "DSM 登录失败（错误码 400）：账号或密码错误", since: nowSec() - 3600 }]]);
  const FAKE_SPKI = "3f5a9c0e7b2d4f6a8c1e3b5d7f9a0c2e4b6d8f0a1c3e5b7d9f1a3c5e7b9d0f2a";

  function mapRule(rule, kind = "mapped", old = null, extra = {}) {
    const port = nextPort;
    nextPort = nextPort >= 41010 ? 41006 : nextPort + 1;
    const addr = `${PUBLIC_IP}:${port}`;
    const time = nowSec() - (kind === "mapped" ? 2 * 3600 : 0);
    const history = [...(mappings.get(rule.id)?.history ?? []), { addr, time }].slice(-5);
    mappings.set(rule.id, { addr, since: time, history });
    triggers.set(rule.id, `queued:${kind === "mapped" ? "mapped" : kind}`);
    record(rule, { time, kind, addr, old, steps: stepResults(rule, addr), ...extra });
  }

  /** Adds an event with the rule's snapshot fields (ui-rpc §8 EventRecord). */
  function record(rule, fields) {
    eventSeq += 1;
    const ok = fields.steps.every((s) => s.status !== "failed");
    const ev = {
      seq: eventSeq,
      gen: sessions.get(rule.id) ?? 0,
      rev: 0,
      ok,
      finished: fields.time + 1,
      notice: "",
      proto: rule.proto,
      local_port: rule.local_port,
      dnat_mode: rule.dnat.mode,
      alerts: rule.alerts.mode === "off" ? "off" : rule.alerts.mode === "custom" ? `custom:${rule.alerts.channels.length}` : "default",
      ...fields,
    };
    events.set(rule.id, [ev, ...(events.get(rule.id) ?? [])].slice(0, 20));
    historyRev.set(rule.id, (historyRev.get(rule.id) ?? 0) + 1);
  }

  // Results in stage order, the DNAT step between sync and publish (pipeline.rs).
  function stepResults(rule, addr) {
    const port = addr.split(":")[1];
    const ran = (stage) =>
      rule.steps.filter((a) => a.stage === stage).map((a, i) => {
        const skipped = a.review || !a.enabled;
        const sent = a.type === "notify" && !skipped ? notifySent(a) : null;
        return {
          id: a.id,
          name: a.name,
          type: a.type,
          stage,
          status: skipped ? "skipped" : "ok",
          message: a.review ? "等你确认，没有执行" : !a.enabled ? "已停用" : a.type === "http" ? "HTTP 200" : sent ? sent.message : a.type === "app" ? `端口已从 41005 改成 ${port}` : "完成",
          attempts: skipped ? 0 : 1,
          ms: skipped ? 0 : 180 + i * 140,
          class: "",
          ...(a.review ? { reason: "review" } : {}),
          ...(sent ? { reason: "sent", params: { sent: sent.ids } } : {}),
          ...(skipped ? {} : { timed: true }),
        };
      });
    const target = dnatTarget(rule, addr);
    const dnat = { id: "dnat", name: "", type: "dnat", stage: "dnat", dnat_mode: rule.dnat.mode, attempts: 1, class: "" };
    const blocked = shadowed && rule.dnat.mode === "follow";
    const dnatResult = rule.dnat.mode === "none"
      ? { ...dnat, status: "skipped", reason: "not_required", message: "无需转发", attempts: 0, ms: 0 }
      : blocked
        ? { ...dnat, status: "failed", reason: "shadowed", message: `转发被拦截：${shadowLine(rule)}`, target, ms: 40, timed: true }
        : { ...dnat, status: "ok", reason: "switched", params: { target }, message: `→ ${target}`, target, ms: 40, timed: true };
    // A failed step before the notify stage: notify steps do not send (pipeline.rs).
    const notify = ran("notify").map((r) => blocked && r.status === "ok"
      ? { id: r.id, name: r.name, type: r.type, stage: r.stage, status: "skipped", reason: "prior_failed", message: "前面的步骤没有全部成功，不发送", attempts: 0, ms: 0, class: "" }
      : r);
    return [...ran("sync"), dnatResult, ...ran("publish"), ...notify];
  }

  /** fw.rs `path`: the problem a rule above the jump makes for the follow forward. */
  function shadowLine(rule) {
    const iface = rule.interface || config.general.wan_interface || "ppp0";
    return `路由器上有别的规则先接走了 ${iface} 上 ${rule.proto} ${rule.local_port} 的连接：-A PREROUTING -i ${iface} -p ${rule.proto} -m ${rule.proto} --dport ${rule.local_port} -j RETURN`;
  }

  /** The channels a notify step sends to: its own, else the defaults. */
  function notifySent(a) {
    const ids = a.channel ? [a.channel] : [...config.notify.channels];
    const names = ids.map((id) => config.channels.find((c) => c.id === id)?.name ?? id);
    return { ids, message: `已发送：${names.join("、")}` };
  }

  function dnatTarget(rule, addr) {
    if (rule.dnat.mode === "none") return null;
    const port = rule.dnat.mode === "fixed" ? rule.dnat.port : Number(addr.split(":")[1]);
    return `${rule.dnat.host}:${port}`;
  }

  function syncMappings() {
    for (const rule of config.rules) if (rule.enabled && !mappings.has(rule.id)) mapRule(rule);
  }
  syncMappings();
  // An older offline failure of the Plex rule, retried before the mapping above.
  {
    const time = nowSec() - 3 * 3600;
    // Recorded by an older version: no seq, no DNAT step, only a notice summary.
    events.set("plex", [...(events.get("plex") ?? []), {
      time, kind: "retry", addr: `${PUBLIC_IP}:41004`, old: null, ok: false,
      steps: [
        { id: "publish", name: "同步 Plex 公开端口", type: "app", stage: "publish", status: "failed", message: "连接 192.168.77.20:32400 超时", attempts: 3, ms: 15020, class: "offline" },
        { id: "gist", name: "发布到 Gist", type: "gist", stage: "publish", status: "skipped", message: "前面的步骤失败，已停止", attempts: 0, ms: 0, class: "" },
        { id: "nas", name: "同步到 NAS", type: "ssh", stage: "publish", status: "skipped", message: "前面的步骤失败，已停止", attempts: 0, ms: 0, class: "" },
      ],
      finished: time + 16,
      notice: "离线类失败，重试仍失败才通知",
    }]);
  }

  function ruleStatus(rule, index) {
    const m = mappings.get(rule.id);
    const failing = warning && index === 1;
    const live = running && rule.enabled;
    const starting = (startingUntil.get(rule.id) ?? 0) > Date.now();
    const current = live && m && !failing && !starting ? m.addr : null;
    const servers = new Set(rule.stun_servers.length ? rule.stun_servers : config.general.stun_servers).size;
    const need = config.general.validate && servers >= 2 ? 2 : 1;
    const evs = events.get(rule.id) ?? [];
    return {
      id: rule.id,
      name: rule.name,
      enabled: rule.enabled,
      proto: rule.proto,
      local_port: rule.local_port,
      phase: !live ? "" : failing ? "failing" : m && !starting ? "mapped" : "starting",
      mapped: current,
      current,
      last_mapped: m?.addr ?? null,
      servers: live ? (rule.stun_servers.length ? rule.stun_servers : config.general.stun_servers).slice(0, 2) : [],
      last_probe: live ? nowSec() - 40 : 0,
      error: failing ? `查询公网地址的 STUN 服务器都没有应答（${DEFAULT_STUN[0]}：超时；${DEFAULT_STUN[1]}：超时）` : "",
      keepalive: failing ? "www.example.com:80：请求超时" : "",
      busy: busy.has(rule.id),
      target_ok: live && rule.dnat.mode !== "none" ? !failing : null,
      target_checked: live && rule.proto === "tcp" && rule.dnat.mode !== "none" ? nowSec() - 30 : 0,
      since: live && m ? m.since : 0,
      dnat: live && m ? dnatTarget(rule, m.addr) : null,
      history: m?.history ?? [],
      last_event: evs[0] ?? null,
      last_seq: evs.find((e) => e.seq)?.seq ?? 0,
      trigger: live ? (triggers.get(rule.id) ?? "same") : "",
      quorum: { need, servers, warning: config.general.validate && need < 2 ? "开了「核对公网地址」，但只有 1 台 STUN 服务器，所以收到一个结果就采用" : "" },
      down_since: failing ? nowSec() - 12 * 60 - 30 : 0,
      session: live ? (sessions.get(rule.id) ?? 0) : 0,
      history_rev: historyRev.get(rule.id) ?? 0,
      conflict: "",
    };
  }

  function appPort(app) {
    const rule = config.rules.find((r) => r.steps.some((a) => a.type === "app" && a.app === app.id));
    if (app.type === "plex" && rule?.dnat.mode === "fixed") {
      const m = mappings.get(rule.id);
      return m ? Number(m.addr.split(":")[1]) : null;
    }
    return app.type === "qbittorrent" ? 41006 : 40001;
  }

  function appStatus(app) {
    const p = paused.get(app.id);
    return {
      id: app.id,
      paused: !!p,
      reason: p?.reason ?? "",
      since: p?.since ?? 0,
      checked: p || app.interval === 0 ? 0 : nowSec() - (app.type === "plex" ? 300 : 120),
      port: p ? null : appPort(app),
      error: app.type === "plex" ? "读取 Plex 设置返回 401" : "",
      // Download Station has no port API: the router checks the port over TCP.
      source: p || app.interval === 0 ? "" : app.type === "downloadstation" ? "tcp" : "api",
      tcp_checked: p || app.type !== "downloadstation" ? 0 : nowSec() - 90,
      tcp_ok: p || app.type !== "downloadstation" ? null : true,
    };
  }

  function appCheck(app) {
    const ok = (key, code = "ok", params = {}) => ({ key, status: "ok", code, params });
    const skip = (key) => ({ key, status: "skip", code: "skipped", params: {} });
    const port = appPort(app);
    if (app.type === "qbittorrent") {
      return {
        items: [
          ok("reach"),
          ok("auth", app.api_key ? "api_key" : app.username ? "login" : "whitelist"),
          ok("random_port"),
          ok("upnp"),
          ok("port", "ok", { port: port ?? 0 }),
        ],
        port,
        resumed: false,
      };
    }
    if (app.type === "plex" && (app.device_key || app.token)) {
      return {
        items: [ok("reach"), ok("auth", app.device_key ? "plex_tv" : "token"), ok("manual_port"), ok("port", "ok", { port: port ?? 0 })],
        port,
        resumed: false,
      };
    }
    if (app.type === "plex") {
      return {
        items: [ok("reach"), { key: "auth", status: "fail", code: "unauthorized", params: { status: 401 } }, skip("manual_port"), skip("port")],
        port: null,
        resumed: false,
      };
    }
    if (app.fingerprint === FAKE_SPKI || app.tls_name || app.url.startsWith("http://")) {
      const tls = app.url.startsWith("http://")
        ? { key: "tls", status: "warn", code: "plain_http", params: {} }
        : app.tls_name ? ok("tls", "public", { name: app.tls_name }) : ok("tls", "pinned");
      const resumed = paused.delete(app.id);
      return { items: [ok("reach"), tls, ok("auth", "login"), ok("permission"), ok("port", "ok", { port: port ?? 0 })], port, resumed };
    }
    const code = app.fingerprint ? "pin_mismatch" : "untrusted";
    return {
      items: [ok("reach"), { key: "tls", status: "fail", code, params: { spki: FAKE_SPKI } }, skip("auth"), skip("permission"), skip("port")],
      port: null,
      resumed: false,
    };
  }

  function status() {
    const rules = config.rules.map((rule, i) => ({ ...ruleStatus(rule, i), ...statusPatch.rules?.[rule.id] }));
    // The follow rule whose last switch found its forward shadowed.
    const follow = shadowed ? config.rules.find((r) => r.enabled && r.dnat.mode === "follow" && mappings.has(r.id)) : undefined;
    snapshotSeq += 1;
    return {
      version: VERSION,
      commit: "preview",
      pid: 4242,
      boot_id: bootId,
      snapshot_seq: snapshotSeq,
      phase: "running",
      started,
      now: nowSec(),
      wan: config.general.wan_interface || "ppp0",
      clock: true,
      ...statusPatch,
      fw: {
        ok: !follow,
        message: follow ? `转发被拦截：${shadowLine(follow)}` : "",
        warnings: warning
          ? [`可能先接走 ppp0 上的连接：-A PREROUTING -s 10.0.0.0/8 -i ppp0 -p tcp -m tcp --dport 41002 -j DNAT --to-destination 192.168.77.99:32400`]
          : [],
        checked: fwChecked,
        forwards: rules.filter((r) => r.dnat && r.id !== follow?.id).length,
        forward_dnat: true,
        forward_detail: "",
        ...statusPatch.fw,
      },
      persist: { ok: true, message: "", degraded: "", quarantine_failed: false, held: 0, ...statusPatch.persist },
      rules,
      apps: config.apps.map(appStatus),
      notify: config.notify.channels.length > 0
        ? {
            time: nowSec() - 600, ok: !warning, message: warning ? "tg：连接超时" : "已发送", kind: "failure",
            channels: [
              { id: "bark", state: "delivered", attempts: 1, error: "" },
              ...(warning ? [{ id: "tg", state: "failed", attempts: 4, error: "连接超时", code: "send_failed" }] : []),
            ],
          }
        : null,
    };
  }

  /** Why a test must not run: no version, or not the version saved now (rpc.rs confirmed). */
  function stale(input) {
    const seen = input?.config_version;
    if (typeof seen !== "string" || seen === "") return { conflict: true, code: "version_required", config_version: configVersion() };
    if (seen !== configVersion()) return { conflict: true, code: "config_conflict", config_version: configVersion() };
    return null;
  }

  function needRunning() {
    if (!running) throw new BackendError("后台服务没有运行");
  }

  function findRule(id) {
    const rule = config.rules.find((r) => r.id === id);
    if (!rule) throw new BackendError(`规则 ${id} 不存在`);
    return rule;
  }

  const handlers = {
    load: () => ({
      config: forUi(config),
      secrets: savedPaths(config),
      redacted: redacted(config),
      scripts: scripts(config),
      config_version: configVersion(),
      enabled,
      running,
      version: VERSION,
      wan: config.general.wan_interface || "ppp0",
      auto_wan: "ppp0",
      ssh_pubkey: pubkey,
      ui: { ...ui },
      lan_ip: LAN_IP,
      defaults: {
        stun_servers: [...DEFAULT_STUN],
        keepalive_hosts: [...DEFAULT_KEEPALIVE],
        templates: clone(TEMPLATES),
        app_interval: { ...APP_INTERVAL },
      },
      template_vars: TEMPLATE_VARS,
    }),
    status: () => (running ? { running: true, status: status() } : { running: false }),
    save: (input) => {
      if (!input?.config) throw new BackendError("缺少配置", "bad_request");
      // A save names the version it edited; another writer may have changed the file since.
      if (typeof input.base_version !== "string" || input.base_version === "") {
        return { saved: false, conflict: true, code: "version_required", config_version: configVersion() };
      }
      if (input.base_version !== configVersion()) {
        return { saved: false, conflict: true, code: "config_conflict", config_version: configVersion() };
      }
      const next = clone(input.config);
      const list = (v) => (Array.isArray(v) ? v : []);
      const reenter = mergeSecrets(next, config, { clear: list(input.clear), fresh: list(input.fresh), keep: list(input.keep), renamed: list(input.renamed) });
      const issues = [...reenter, ...validate(next)];
      next.apps.forEach((app, i) => {
        // device_key is written by plex_link only.
        const old = config.apps.find((a) => a.id === app.id);
        if (app.type === "plex" && app.device_key && app.device_key !== old?.device_key) {
          issues.push({ path: `apps.${i}.device_key`, code: "read_only" });
        }
      });
      if (issues.length) return { saved: false, issues, config_version: configVersion() };
      const oldIds = new Set(config.rules.map((r) => r.id));
      const before = config;
      const starts = running
        ? [...restartedRules(before, next, "ppp0"), ...next.rules.filter((r) => r.enabled && !oldIds.has(r.id))]
        : [];
      const saved = new Map(starts.map((r) => [r.id, mappings.get(r.id)?.addr ?? null]));
      const seqs = new Map(starts.map((r) => [r.id, events.get(r.id)?.find((e) => e.seq)?.seq ?? 0]));
      for (const app of next.apps) {
        const before = config.apps.find((a) => a.id === app.id);
        if (before && JSON.stringify(before) !== JSON.stringify(app)) paused.delete(app.id);
      }
      config = next;
      wrote();
      for (const id of [...mappings.keys()]) if (!config.rules.some((r) => r.id === id && r.enabled)) mappings.delete(id);
      for (const id of [...events.keys()]) if (!config.rules.some((r) => r.id === id)) events.delete(id);
      if (running) for (const rule of config.rules) if (rule.enabled && !mappings.has(rule.id) && oldIds.has(rule.id)) mapRule(rule);
      if (running) syncMappings();
      // A new local port gets a new public port; other restarts keep the address.
      const restarted = starts.map((rule) => {
        const old = before.rules.find((r) => r.id === rule.id);
        sessions.set(rule.id, ++sessionSeq);
        if (old?.enabled && old.local_port !== rule.local_port && saved.get(rule.id)) {
          mapRule(rule, "changed", saved.get(rule.id));
        } else {
          triggers.set(rule.id, "same");
        }
        startingUntil.set(rule.id, Date.now() + asyncStepMs * 3);
        return { id: rule.id, session: sessionSeq, saved: saved.get(rule.id), seq: seqs.get(rule.id) };
      });
      return { saved: true, config_version: configVersion(), reloaded: running, restarted };
    },
    enable: () => {
      enabled = true;
      if (toggleFail) return { enabled, running, daemon: running ? "running" : "stopped", watchdog: false, ok: false, code: toggleFail };
      running = true;
      syncMappings();
      return { enabled: true, running: true, daemon: "running", watchdog: true, ok: true };
    },
    disable: () => {
      enabled = false;
      if (toggleFail) return { enabled, running, daemon: running ? "running" : "stopped", watchdog: false, fw_cleared: false, ok: false, code: toggleFail };
      running = false;
      return { enabled: false, running: false, daemon: "stopped", watchdog: false, fw_cleared: true, ok: true };
    },
    probe: (input) => {
      needRunning();
      findRule(input?.rule);
      return null;
    },
    resync: (input) => {
      needRunning();
      const rule = findRule(input?.rule);
      if (!mappings.has(rule.id)) throw new BackendError("没有当前映射", "no_mapping");
      busy.add(rule.id);
      const t = setTimeout(() => {
        busy.delete(rule.id);
        const m = mappings.get(rule.id);
        mapRule(rule, "resync", m?.addr ?? null);
      }, asyncStepMs * 3);
      timers.add(t);
      return null;
    },
    fw_apply: () => {
      needRunning();
      fwChecked = nowSec();
      return null;
    },
    logs: (input) => {
      const n = Math.min(Math.max(Number(input?.lines) || 200, 1), 2000);
      return { lines: logLines().slice(-n) };
    },
    events: (input) => ({ events: events.get(input?.rule) ?? [] }),
    test_step: (input) => {
      // Runs only the config the page confirmed (ui-rpc §3 test_step, rpc.rs confirmed).
      const refused = stale(input);
      if (refused) return { tested: false, ...refused };
      if (staleTests > 0) {
        staleTests -= 1;
        throw new BackendError("守护进程还没有加载这份配置", "config_stale");
      }
      // The order of ui-rpc §3 test_step; the daemon runs it once on the rule's worker.
      const rule = config.rules.find((r) => r.id === input?.rule);
      if (!rule) throw new BackendError(`规则 ${input?.rule} 不存在`, "no_rule");
      const a = rule.steps.find((x) => x.id === input?.step);
      if (!a) throw new BackendError(`步骤 ${input?.step} 不存在`, "no_step");
      if (a.review) throw new BackendError("步骤待确认", "needs_review");
      if (!rule.enabled || !a.enabled) throw new BackendError("规则或步骤已停用", "disabled");
      if (!running) throw new BackendError("后台服务没有运行", "not_running");
      if (busy.has(rule.id)) throw new BackendError("正在执行流程", "busy");
      // Notify steps need a current mapping too.
      const addr = ruleStatus(rule, config.rules.indexOf(rule)).current;
      if (!addr) throw new BackendError("没有当前映射", "no_mapping");
      const head = { id: a.id, name: a.name, type: a.type, stage: a.stage };
      onRun?.("test_step", input);
      if (a.type === "ssh" && !pubkey) return { ...head, status: "failed", message: "还没有 SSH 密钥，到「设置」里生成或导入", attempts: 1, ms: 3, timed: true };
      if (a.type === "notify") {
        const sent = notifySent(a);
        return { ...head, status: "ok", reason: "sent", params: { sent: sent.ids }, message: sent.message, attempts: 1, ms: 412, timed: true };
      }
      const port = addr.split(":")[1];
      const message = { http: "HTTP 200", gist: "已更新，读回来的内容一致", ssh: "完成（退出码 0）", script: "完成（退出码 0）", app: `端口已是 ${port}` }[a.type];
      return { ...head, status: "ok", message, attempts: 1, ms: 412, timed: true };
    },
    inspect_step: (input) => {
      const rule = config.rules.find((r) => r.id === input?.rule);
      const a = rule?.steps.find((x) => x.id === input?.step);
      if (!a) throw new BackendError(`步骤 ${input?.step} 不存在`, "no_step");
      if (a.type !== "script") throw new BackendError("不是脚本步骤", "bad_request");
      return { script: scrub(a.script, config), review: a.review, config_version: configVersion() };
    },
    test_channel: (input) => {
      const refused = stale(input);
      if (refused) return { sent: false, ...refused };
      const ch = config.channels.find((c) => c.id === input?.channel);
      if (!ch) throw new BackendError("通知方式不存在，可能已经删除", "no_channel");
      onRun?.("test_channel", input);
      return { sent: true, message: { bark: "Bark 已接受", telegram: "Telegram 已接受", webhook: "HTTP 200" }[ch.type] };
    },
    app_check: (input) => {
      const app = config.apps.find((a) => a.id === input?.app);
      if (!app) throw new BackendError("应用连接不存在，可能已经删除");
      return appCheck(app);
    },
    // Known here so that `dispatch` takes it; `linkPlex` answers.
    plex_link: () => null,
    doctor: () => [
      { name: "daemon", level: running ? "ok" : "warn", detail: running ? "运行中" : "未运行" },
      { name: "config", level: "ok", detail: `${config.rules.length} 条规则` },
      { name: "wan", level: "ok", detail: "ppp0" },
      { name: "clock", level: "ok", detail: "已同步" },
      { name: "tools", level: "ok", detail: "iptables iptables-restore conntrack dbclient dropbearkey" },
      { name: "forward", level: "ok", detail: "防火墙已放行转发" },
      { name: "dnat", level: "ok", detail: "2 条转发，排在 PREROUTING 表的第 1 条" },
      healthy
        ? { name: "vts", level: "ok", detail: "和路由器自带的端口转发没有冲突" }
        : { name: "vts", level: "warn", detail: "规则 plex 的端口和已关闭的端口转发「web」重复，重新打开它就会冲突" },
      // Listed only when a step needs the key (diag.rs).
      ...(pubkey ? [] : [{ name: "ssh", level: "error", detail: "规则里有 SSH 步骤，但还没有密钥，到「设置」里生成或导入" }]),
    ],
    nat_check: (input) => {
      const proto = input?.proto === "tcp" ? "tcp" : "udp";
      const mapping = typeof nat === "string" ? nat : nat[proto];
      if (mapping === "error") throw new BackendError("读不出外网接口，到「设置」里填写：nvram get wan_primary：exit 1");
      // One answer cannot tell; a symmetric NAT shows every server another port.
      const answered = mapping === "unknown" ? 1 : 3;
      const answers = DEFAULT_STUN.slice(0, 3).map((server, i) =>
        [server, i < answered ? `${PUBLIC_IP}:${mapping === "dependent" ? 41006 + i : 41008}` : "超时"]);
      const kind = mapping === "dependent" ? 4 : mapping === "independent" && proto === "udp" ? 3 : 0;
      return {
        proto,
        local_port: Number(input?.port) || 41010,
        answers,
        mapping,
        filtering: proto === "udp" && mapping !== "unknown" ? "address_port" : "unknown",
        filtering_detail: "",
        nat_type: kind,
        mapped: answers[0][1],
        summary: `${
          { independent: "公网端口对所有目标都一样，可以穿透", dependent: "公网端口随目标变化，不能穿透" }[mapping] ?? "应答的服务器不到两台，没法判断能不能穿透"}。${
          { 3: "NAT3 端口受限锥形", 4: "NAT4 对称型" }[kind] ?? "NAT 类型未定"}，${
          proto === "tcp" ? "TCP 不检测过滤方式" : mapping === "unknown" ? "服务器不支持检测过滤方式" : "按地址和端口过滤外来的连接"}`,
      };
    },
    lan_hosts: () => {
      if (!lanHosts) throw new BackendError("未知的请求", "bad_request");
      const name = "客厅电视柜后面的 NAS（设备名写满 64 个字符，用来检查选中以后的截断和下拉列表里的换行，不会把页面撑宽）";
      return { hosts: lanHosts.map((h, i) => (longData && i === 0 ? { ...h, name } : { ...h })) };
    },
    ssh_keygen: (input) => {
      if (pubkey && !input?.force) throw new BackendError("已有密钥；重新生成需要确认");
      pubkey = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(Date.now() % 100000)} ratatoskr@router`;
      return { pubkey };
    },
    ssh_import: (input) => {
      if ((input?.key_b64 === undefined) === (input?.key === undefined)) throw new BackendError("key_b64 和 key 二选一", "bad_request");
      const bytes = input.key_b64 !== undefined ? Buffer.from(String(input.key_b64), "base64") : Buffer.from(String(input.key));
      if (bytes.length < 1 || bytes.length > 16 * 1024) throw new BackendError("私钥大小应为 1 字节到 16 KiB");
      // OpenSSH and PEM keys are text; a dropbear key starts with its key type.
      const text = bytes.toString("latin1");
      if (!/PRIVATE KEY/.test(text) && !text.includes("ssh-ed25519")) throw new BackendError("这不是私钥。只支持没有密码的 OpenSSH 私钥，或 Dropbear 格式");
      pubkey = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(bytes.length)} imported`;
      return { pubkey };
    },
    // Two steps (ui-rpc §3 ssh_trust): read the host keys, then trust one and log in.
    ssh_trust: (input) => {
      if (!pubkey) throw new BackendError("还没有 SSH 密钥，先生成或导入密钥");
      const target = String(input?.target ?? "");
      const m = /^([A-Za-z0-9._][A-Za-z0-9._-]*)@([A-Za-z0-9.][A-Za-z0-9.-]*)$/.exec(target);
      if (!m) throw new BackendError("目标格式应为 用户@主机", "bad_request");
      const host = m[2];
      const port = Number(input?.port) || 22;
      const fingerprint = `SHA256:${fakeKey(host.length + port).slice(0, 43)}`;
      if (input?.fingerprint === undefined) {
        return { stage: "probe", host, port, fingerprints: [fingerprint], lines: [`${host} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(port)}`] };
      }
      if (input.fingerprint !== fingerprint) throw new BackendError("主机现在的指纹和你确认的不一样，没有信任它");
      const login = !host.includes("deny");
      return { stage: "trusted", host, port, fingerprint, login, error: login ? "" : "认证失败：对方没有接受密钥" };
    },
    import_lucky: (input) => {
      if (input?.json !== undefined) {
        try {
          JSON.parse(input.json);
        } catch {
          throw new BackendError("无法解析 Lucky 导出内容");
        }
      } else if (!input?.url || !input?.token) {
        throw new BackendError("缺少 Lucky 地址或 OpenToken");
      }
      const taken = new Set(config.rules.map((r) => r.id));
      let id = "lucky-nas";
      for (let i = 2; taken.has(id); i++) id = `lucky-nas-${i}`;
      // Callback scripts may hold credentials: they come along only when asked.
      const scripts = input?.include_scripts === true;
      config.rules.push({
        id, name: "NAS 网页（Lucky）", enabled: false, proto: "tcp", local_port: 41003, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "follow", host: "192.168.77.20", port: 0 },
        note: "", alerts: { mode: "global", channels: [] },
        steps: scripts
          ? [step({ id: "lucky-script", name: "Lucky 回调脚本", type: "script", stage: "publish", enabled: false, review: true, script: 'curl -s "https://example.com/hook?token=preview-hook-token&addr=$PUBLIC_ADDR"\n' })]
          : [],
      });
      wrote();
      return {
        imported: [id],
        skipped: [{ name: "IPv6 测试", reason: "不支持 IPv6 规则" }],
        found: 2,
        over_limit: 0,
        review: scripts ? [{ rule: id, step: "lucky-script" }] : [],
        scripts_skipped: scripts ? [] : [{ rule: id, step: "lucky-script" }],
        reloaded: running,
      };
    },
    ui: (input) => {
      if (input?.lang !== undefined) ui.lang = input.lang;
      if (input?.mode !== undefined) ui.mode = input.mode;
      return { lang: ui.lang, mode: ui.mode };
    },
  };

  function logLines() {
    const base = nowSec() - 3 * 3600;
    const stamp = (s) => new Date((base + s) * 1000).toISOString().replace("T", " ").slice(0, 19);
    const out = [
      `${stamp(0)} info daemon 启动 ${VERSION} (preview)`,
      `${stamp(1)} info daemon WAN 接口：无 → ppp0`,
      `${stamp(2)} info daemon 配置已重新加载`,
    ];
    let s = 3;
    for (const rule of config.rules) {
      const m = mappings.get(rule.id);
      if (!rule.enabled || !m) continue;
      out.push(`${stamp(s++)} info ${rule.id} 公网映射：${m.addr}`);
      const target = dnatTarget(rule, m.addr);
      if (target) out.push(`${stamp(s++)} info ${rule.id} DNAT → ${target}`);
      for (const a of rule.steps) if (a.enabled && !a.review) out.push(`${stamp(s++)} info ${rule.id} 步骤 ${a.id} 成功`);
    }
    for (let i = 0; i < 30; i++) out.push(`${stamp(60 + i * 300)} info daemon 自检：转发规则完整，防火墙放行`);
    return out;
  }

  function finish(rid, target, run) {
    try {
      results.set(rid, { v: 1, rid, target, state: "done", data: run() });
    } catch (error) {
      const message = error instanceof BackendError ? error.message : "内部错误";
      const code = error instanceof BackendError ? error.code : undefined;
      results.set(rid, { v: 1, rid, target, state: "error", error: { message, ...(code ? { code } : {}) } });
    }
  }

  // plex_link: a code after one step, the link after eight (ui-rpc §8).
  function linkPlex(rid, input) {
    const target = "plex_link";
    const later = (steps, run) => {
      const timer = setTimeout(() => {
        timers.delete(timer);
        run();
      }, asyncStepMs * steps);
      timers.add(timer);
    };
    const app = config.apps.find((a) => a.id === input?.app);
    if (!app || app.type !== "plex") {
      later(1, () => finish(rid, target, () => {
        throw new BackendError(app ? "这个连接不是 Plex" : "应用连接不存在，可能已经删除");
      }));
      return;
    }
    const pin = { code: "K7QX", url: "https://plex.tv/link/?pin=K7QX", expires_in: 900 };
    const url = app.url;
    later(1, () => results.set(rid, { v: 1, rid, target, state: "running", data: pin }));
    later(8, () => finish(rid, target, () => {
      // The connection changed while the code was out (ui-rpc §3 plex_link).
      const now = config.apps.find((a) => a.id === app.id);
      if (now !== app || now.url !== url) throw new BackendError("连接在关联期间被修改", "link_conflict");
      app.device_key = "preview-device-key";
      app.token = "";
      wrote();
      return { linked: true, config_version: configVersion(), reloaded: running };
    }));
  }

  function dispatch(param) {
    const m = /^rpc:([a-z0-9]{12}):([a-z_]+):([sa]):(zh|en)$/.exec(param ?? "");
    if (!m) return false;
    const [, rid, target, kind] = m;
    const handler = handlers[target];
    const name = `ratatoskr_rpc_${rid}.req`;
    const raw = uploads.get(name);
    uploads.delete(name);
    let input = null;
    if (raw !== undefined) {
      try {
        input = JSON.parse(raw);
      } catch {
        results.set(rid, { v: 1, rid, target, state: "error", error: { code: "bridge_bad_request" } });
        return true;
      }
    }
    if (!handler || (kind === "a") !== ASYNC_TARGETS.has(target)) {
      results.set(rid, { v: 1, rid, target, state: "error", error: { code: "bridge_bad_request" } });
      return true;
    }
    if (maintenance && !READ_ONLY.has(target)) {
      results.set(rid, { v: 1, rid, target, state: "error", error: { code: "bridge_maintenance" } });
      return true;
    }
    if (lifeBusy && (target === "enable" || target === "disable")) {
      results.set(rid, { v: 1, rid, target, state: "error", error: { code: "bridge_busy" } });
      return true;
    }
    const extra = input && typeof input === "object" ? Object.keys(input).filter((k) => !(INPUT_FIELDS[target] ?? []).includes(k)) : [];
    if (extra.length > 0) {
      results.set(rid, { v: 1, rid, target, state: "error", error: { code: "bad_request", message: `未知字段：${extra.join(", ")}` } });
      return true;
    }
    if (kind === "s") {
      finish(rid, target, () => handler(input));
      return true;
    }
    results.set(rid, { v: 1, rid, target, state: "running" });
    if (target === "plex_link") {
      linkPlex(rid, input);
      return true;
    }
    const timer = setTimeout(() => {
      timers.delete(timer);
      finish(rid, target, () => handler(input));
    }, target === "nat_check" ? asyncStepMs * 3 : asyncStepMs);
    timers.add(timer);
    return true;
  }

  const server = createServer(async (req, res) => {
    const send = (type, body, code = 200, cache = "no-store") => {
      res.writeHead(code, { "Content-Type": type, "Cache-Control": cache });
      res.end(body);
    };
    const path = new URL(req.url ?? "/", "http://preview.invalid").pathname;
    try {
      if (req.method === "POST" && path === "/_upload") {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        const form = await new Request("http://preview.invalid/", {
          method: "POST",
          headers: { "content-type": req.headers["content-type"] ?? "" },
          body: Buffer.concat(chunks),
        }).formData();
        for (const [field, value] of form) {
          if (!/^ratatoskr_rpc_[a-z0-9]{12}\.req$/.test(field) || typeof value === "string") {
            return send("text/plain", "Bad upload", 400);
          }
          const text = await value.text();
          uploads.set(field, text);
          onUpload?.(field, text);
        }
        return send("text/plain", "OK");
      }

      if (req.method === "POST" && path === "/_api/") {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        if (loginExpires) return send("text/html", "<!doctype html><title>Login</title>");
        const { id, method, params } = JSON.parse(Buffer.concat(chunks).toString());
        if (method !== "ratatoskr_config.sh" || !Array.isArray(params) || !dispatch(params[0])) {
          return send("application/json", JSON.stringify({ result: "bad request" }));
        }
        return send("application/json", JSON.stringify({ result: id }));
      }

      if (req.method !== "GET") return send("text/plain", "Method not allowed", 405);

      if (path === "/_temp/ratatoskr_status.json") {
        if (loginExpires) return send("text/html", "<!doctype html><title>Login</title>");
        if (!running) return send("text/plain", "Not found", 404);
        return send("application/json", JSON.stringify(status()));
      }
      const result = /^\/_temp\/ratatoskr_rpc_([a-z0-9]{12})\.json$/.exec(path);
      if (result) {
        const env = results.get(result[1]);
        if (!env) return send("text/plain", "Not found", 404);
        return send("application/json", JSON.stringify(env));
      }

      if (path === "/Module_Softcenter.asp") return send("text/plain; charset=utf-8", "软件中心");
      if (emptyAssets.has(path)) return send(emptyAssets.get(path), "", 204);

      const bundle = /^\/res\/(ratatoskr-app\.[0-9a-f]{20}\.(js|css))$/.exec(path);
      if (bundle) {
        const type = bundle[2] === "js" ? "text/javascript; charset=utf-8" : "text/css; charset=utf-8";
        return send(type, await readFile(new URL(bundle[1], resources)), 200, "public, max-age=31536000, immutable");
      }

      if (path === "/" || path === "/Module_ratatoskr.asp") {
        const html = (await readFile(pageFile, "utf8")).replace('<% nvram_get("sc_skin"); %>', "ASUSWRT");
        return send("text/html; charset=utf-8", html);
      }

      if (staticFiles.has(path)) {
        const [type, file] = staticFiles.get(path);
        return send(type, await readFile(file));
      }
      return send("text/plain", "Not found", 404);
    } catch (error) {
      const missing = error?.code === "ENOENT";
      return send("text/plain", missing ? "Run npm run build first" : "Invalid request", missing ? 404 : 400);
    }
  });

  server.on("close", () => {
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
  });
  // Tests: a target's answer without the bridge, after its field check.
  server.call = (target, input) => {
    const extra = Object.keys(input ?? {}).filter((k) => !(INPUT_FIELDS[target] ?? []).includes(k));
    if (extra.length > 0) throw new BackendError(`未知字段：${extra.join(", ")}`, "bad_request");
    return handlers[target](input === undefined ? null : clone(input));
  };
  return server;
}

if (import.meta.main) {
  const server = createPreviewServer();
  server.listen(Number(process.env.PORT ?? 4173), "127.0.0.1", () => {
    console.log(`http://127.0.0.1:${server.address().port}/Module_ratatoskr.asp`);
  });
}
