// Adapted from bifrost (MIT): web/preview/server.mjs.
// Preview server with a fake bridge for every target in docs/dev/ui-rpc.md.
// All data is fake: LAN 192.168.77.x, public 203.0.113.0/24, ports 41000–41010.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { restartedRules } from "../src/core/config.ts";

const pluginDir = new URL("../../plugin/ratatoskr/", import.meta.url);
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
  notify: [...SAFE, ...TEXT, ...OUTCOME],
  url: [...SAFE, ...TEXT],
  text: [...SAFE, ...TEXT],
  gist: [...SAFE, ...TEXT, "secret"],
  shell: [...SAFE],
};

// Built-in global notification templates (the backend ships the same).
const TEMPLATES = {
  success: { title: "{{name}} {{headline}}", body: "公网地址：{{addr}}\n原地址：{{old_addr}}\n转发到：{{target}}\n中断时长：{{down_for}}\n{{note}}\n{{result}}" },
  failure: { title: "{{name}} 联动失败", body: "公网地址：{{addr}}\n{{result}}\n{{note}}" },
  down: { title: "{{name}} STUN 中断", body: "已中断 {{down_for}}\n上次的地址：{{addr}}\n错误：{{error}}" },
  up: { title: "{{name}} STUN 已恢复", body: "公网地址：{{addr}}\n中断时长：{{down_for}}" },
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

function sampleConfig() {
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
      { id: "bark", name: "Bark 手机", type: "bark", server: "https://api.day.app", key: "preview-bark-key", group: "ratatoskr", sound: "", level: "timeSensitive", copy: "", icon: "" },
      { id: "tg", name: "Telegram", type: "telegram", api: "https://api.telegram.org", token: "preview-tg-token", chat_id: "100200300" },
    ],
    rules: [
      {
        id: "qb", name: "qBittorrent", enabled: true, proto: "tcp", local_port: 41001, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "follow", host: "192.168.77.10", port: 0 },
        note: "", alerts: { mode: "global", channels: [] },
        steps: [
          step({
            id: "qb-port", name: "更新 qB 监听端口", type: "http", stage: "sync", method: "POST",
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

function secretSlots(cfg) {
  const out = [];
  for (const ch of cfg.channels) {
    const base = `channels/${ch.id}`;
    if (ch.type === "bark") out.push([`${base}/key`, ch, "key"]);
    if (ch.type === "telegram") out.push([`${base}/token`, ch, "token"]);
    if (ch.type === "webhook") {
      out.push([`${base}/url`, ch, "url"]);
      for (const h of ch.headers) if (h.secret) out.push([`${base}/headers/${h.name}`, h, "value"]);
    }
  }
  const appFields = { qbittorrent: ["api_key", "password"], plex: ["token", "device_key"], downloadstation: ["password"] };
  for (const app of cfg.apps) {
    for (const field of appFields[app.type]) out.push([`apps/${app.id}/${field}`, app, field]);
  }
  for (const rule of cfg.rules) {
    for (const a of rule.steps) {
      const base = `rules/${rule.id}/steps/${a.id}`;
      if (a.type === "gist") out.push([`${base}/token`, a, "token"], [`${base}/secret`, a, "secret"]);
      if (a.type === "http") for (const h of a.headers) if (h.secret) out.push([`${base}/headers/${h.name}`, h, "value"]);
    }
  }
  return out;
}

const clone = (v) => structuredClone(v);

function forUi(cfg) {
  const copy = clone(cfg);
  for (const [, obj, key] of secretSlots(copy)) obj[key] = "";
  return copy;
}

function savedPaths(cfg) {
  return secretSlots(cfg).filter(([, obj, key]) => obj[key] !== "").map(([path]) => path);
}

function mergeSecrets(next, old, clear) {
  const saved = new Map(secretSlots(old).map(([path, obj, key]) => [path, obj[key]]));
  for (const [path, obj, key] of secretSlots(next)) {
    if (obj[key] === "" && !clear.includes(path) && saved.has(path)) obj[key] = saved.get(path);
  }
}

// ---- validation (port of config.rs validate) ----------------------------

const METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE"];
const validId = (s) => /^[a-z0-9_-]{1,32}$/.test(s);
const validName = (s) => [...s].length <= 64 && !/[\u0000-\u001f\u007f"\\{}<>`$]/.test(s);
const validHostname = (h) => h.length <= 253 && /^[A-Za-z0-9.-]*$/.test(h);
const validIfname = (s) => s.length > 0 && s.length <= 15 && /^[A-Za-z0-9._-]+$/.test(s);
const validUrl = (s) => /^https?:\/\//.test(s) && !/\s/.test(s) && s.length <= 2048;
const validHeaderName = (s) => /^[A-Za-z0-9_-]+$/.test(s);

function validHostPort(s) {
  const m = /^([^:\s]+)(?::(\d{1,5}))?$/.exec(s);
  if (!m || !m[1]) return false;
  if (m[2] !== undefined && (Number(m[2]) < 1 || Number(m[2]) > 65535)) return false;
  return validHostname(m[1]);
}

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
  const servers = (path, list) => {
    if (list.length > 32) push(path, "too_many");
    list.forEach((s, i) => validHostPort(s) || push(`${path}.${i}`, "invalid_server"));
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
  servers("general.stun_servers", g.stun_servers);
  servers("general.keepalive_hosts", g.keepalive_hosts);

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
      tpl(`${p}.body`, ch.body, "notify");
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
    servers(`${p}.stun_servers`, rule.stun_servers);
    servers(`${p}.keepalive_hosts`, rule.keepalive_hosts);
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

class BackendError extends Error {}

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
  enabled: initialEnabled = process.env.RATATOSKR_STATE !== "disabled",
  running: initialRunning = !["disabled", "stopped"].includes(process.env.RATATOSKR_STATE ?? ""),
  warning = process.env.RATATOSKR_STATE === "warning",
  lang = "",
  mode = "",
  sshKey = true,
  asyncStepMs = 700,
  loginExpires = false,
  // Tests: sees every uploaded request body.
  onUpload,
  pageFile = new URL("../dist/Module_ratatoskr.asp", import.meta.url),
  resources = new URL("../dist/res/", import.meta.url),
} = {}) {
  const nowSec = () => Math.floor(Date.now() / 1000);
  const started = nowSec() - 3 * 3600 - 17 * 60;
  let config = sampleConfig();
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
  // STUN sessions: number and end of the "starting" phase, by rule.
  const sessions = new Map();
  const startingUntil = new Map();
  let sessionSeq = 0;
  // Connections paused by an auth failure; a passing check resumes them.
  const paused = new Map([["ds", { reason: "DSM 登录失败（错误码 400）：账号或密码错误", since: nowSec() - 3600 }]]);
  const FAKE_SPKI = "3f5a9c0e7b2d4f6a8c1e3b5d7f9a0c2e4b6d8f0a1c3e5b7d9f1a3c5e7b9d0f2a";

  function mapRule(rule, kind = "mapped", old = null) {
    const port = nextPort;
    nextPort = nextPort >= 41010 ? 41006 : nextPort + 1;
    const addr = `${PUBLIC_IP}:${port}`;
    const time = nowSec() - (kind === "mapped" ? 2 * 3600 : 0);
    const history = [...(mappings.get(rule.id)?.history ?? []), { addr, time }].slice(-5);
    mappings.set(rule.id, { addr, since: time, history });
    const record = {
      time,
      kind,
      addr,
      old,
      ok: true,
      steps: stepResults(rule, addr),
      finished: time + 1,
      notice: "",
    };
    events.set(rule.id, [record, ...(events.get(rule.id) ?? [])].slice(0, 20));
  }

  // Results in stage order, the DNAT switch between sync and publish (pipeline.rs).
  function stepResults(rule, addr) {
    const port = addr.split(":")[1];
    const ran = (stage) =>
      rule.steps.filter((a) => a.stage === stage).map((a, i) => ({
        id: a.id,
        name: a.name,
        type: a.type,
        stage,
        status: a.review || !a.enabled ? "skipped" : "ok",
        message: a.review ? "导入的步骤需要确认后才会执行" : !a.enabled ? "已停用" : a.type === "http" ? "HTTP 200" : a.type === "notify" ? "已发送" : a.type === "app" ? `端口已改为 ${port}` : "完成",
        attempts: a.review || !a.enabled ? 0 : 1,
        ms: a.review || !a.enabled ? 0 : 180 + i * 140,
        class: "",
      }));
    const dnat = rule.dnat.mode === "follow"
      ? [{ id: "dnat", name: "DNAT", type: "dnat", stage: "dnat", status: "ok", message: `→ ${dnatTarget(rule, addr)}`, attempts: 1, ms: 40, class: "" }]
      : [];
    return [...ran("sync"), ...dnat, ...ran("publish"), ...ran("notify")];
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
    return {
      id: rule.id,
      name: rule.name,
      enabled: rule.enabled,
      proto: rule.proto,
      local_port: rule.local_port,
      phase: !live ? "" : failing ? "failing" : m && !starting ? "mapped" : "starting",
      mapped: live && m && !failing && !starting ? m.addr : null,
      servers: live ? (rule.stun_servers.length ? rule.stun_servers : config.general.stun_servers).slice(0, 2) : [],
      last_probe: live ? nowSec() - 40 : 0,
      error: failing ? "所有 STUN 服务器都没有响应（3 秒超时）" : "",
      keepalive: failing ? "www.example.com:80 连接超时" : "",
      busy: busy.has(rule.id),
      target_ok: live && rule.dnat.mode !== "none" ? !failing : null,
      since: live && m ? m.since : 0,
      dnat: live && m ? dnatTarget(rule, m.addr) : null,
      history: m?.history ?? [],
      last_event: events.get(rule.id)?.[0] ?? null,
      down_since: failing ? nowSec() - 12 * 60 - 30 : 0,
      session: live ? (sessions.get(rule.id) ?? 0) : 0,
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
    const rules = config.rules.map(ruleStatus);
    return {
      version: "0.1.0",
      commit: "preview",
      pid: 4242,
      started,
      now: nowSec(),
      wan: "ppp0",
      clock: true,
      fw: {
        ok: true,
        message: "",
        checked: fwChecked,
        forwards: rules.filter((r) => r.dnat).length,
        forward_dnat: true,
      },
      rules,
      apps: config.apps.map(appStatus),
      notify: config.notify.channels.length > 0 ? { time: nowSec() - 600, ok: true, message: "Bark 已接受" } : null,
    };
  }

  function needRunning() {
    if (!running) throw new BackendError("守护进程未运行");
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
      enabled,
      running,
      version: "0.1.0",
      wan: "ppp0",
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
      if (!input?.config) throw new BackendError("缺少配置");
      const next = clone(input.config);
      mergeSecrets(next, config, Array.isArray(input.clear) ? input.clear : []);
      const issues = validate(next);
      if (issues.length) return { saved: false, issues };
      const oldIds = new Set(config.rules.map((r) => r.id));
      const before = config;
      const starts = running
        ? [...restartedRules(before, next, "ppp0"), ...next.rules.filter((r) => r.enabled && !oldIds.has(r.id))]
        : [];
      const saved = new Map(starts.map((r) => [r.id, mappings.get(r.id)?.addr ?? null]));
      for (const app of next.apps) {
        const before = config.apps.find((a) => a.id === app.id);
        if (before && JSON.stringify(before) !== JSON.stringify(app)) paused.delete(app.id);
      }
      config = next;
      for (const id of [...mappings.keys()]) if (!config.rules.some((r) => r.id === id && r.enabled)) mappings.delete(id);
      for (const id of [...events.keys()]) if (!config.rules.some((r) => r.id === id)) events.delete(id);
      if (running) for (const rule of config.rules) if (rule.enabled && !mappings.has(rule.id) && oldIds.has(rule.id)) mapRule(rule);
      if (running) syncMappings();
      // A new local port gets a new public port; other restarts keep the address.
      const restarted = starts.map((rule) => {
        const old = before.rules.find((r) => r.id === rule.id);
        if (old?.enabled && old.local_port !== rule.local_port && saved.get(rule.id)) {
          mapRule(rule, "changed", saved.get(rule.id));
        }
        sessions.set(rule.id, ++sessionSeq);
        startingUntil.set(rule.id, Date.now() + asyncStepMs * 3);
        return { id: rule.id, session: sessionSeq, saved: saved.get(rule.id) };
      });
      return { saved: true, reloaded: running, restarted };
    },
    enable: () => {
      enabled = true;
      running = true;
      syncMappings();
      return { enabled: true, running: true };
    },
    disable: () => {
      enabled = false;
      running = false;
      return { enabled: false, running: false };
    },
    probe: (input) => {
      needRunning();
      findRule(input?.rule);
      return null;
    },
    resync: (input) => {
      needRunning();
      const rule = findRule(input?.rule);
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
      const rule = findRule(input?.rule);
      const a = rule.steps.find((x) => x.id === input?.step);
      if (!a) throw new BackendError(`步骤 ${input?.step} 不存在`);
      if (!mappings.has(rule.id)) throw new BackendError("规则还没有公网映射");
      const head = { id: a.id, name: a.name, type: a.type, stage: a.stage };
      if (a.review) return { ...head, status: "skipped", message: "导入的步骤需要确认后才会执行", attempts: 0, ms: 0 };
      if (a.type === "ssh" && !pubkey) return { ...head, status: "failed", message: "没有 SSH 密钥", attempts: 1, ms: 3 };
      const port = mappings.get(rule.id).addr.split(":")[1];
      const message = { notify: "已发送", http: "HTTP 200", gist: "已更新 Gist", ssh: "退出码 0", script: "退出码 0", app: `端口已是 ${port}` }[a.type];
      return { ...head, status: "ok", message, attempts: 1, ms: 412 };
    },
    test_channel: (input) => {
      const ch = config.channels.find((c) => c.id === input?.channel);
      if (!ch) throw new BackendError(`渠道 ${input?.channel} 不存在`);
      return { message: { bark: "Bark 已接受", telegram: "Telegram 已接受", webhook: "HTTP 200" }[ch.type] };
    },
    app_check: (input) => {
      const app = config.apps.find((a) => a.id === input?.app);
      if (!app) throw new BackendError(`连接 ${input?.app} 不存在`);
      return appCheck(app);
    },
    doctor: () => [
      { name: "daemon", level: running ? "ok" : "error", detail: running ? "PID 4242，运行 3 小时" : "守护进程未运行" },
      { name: "config", level: "ok", detail: `${config.rules.length} 条规则，${config.channels.length} 个通知渠道` },
      { name: "wan", level: "ok", detail: "ppp0（PPPoE），IPv4 已连接" },
      { name: "clock", level: "ok", detail: "NTP 已同步" },
      { name: "tools", level: "ok", detail: "iptables、curl、dropbear 齐全" },
      { name: "forward", level: "ok", detail: "FORWARD 链接受 DNAT 后的连接" },
      { name: "vts", level: "warn", detail: "固件端口转发里有 1 条规则使用 41002，可能冲突" },
      { name: "port", level: "ok", detail: "本地端口没有被其他程序占用" },
      { name: "ssh", level: pubkey ? "ok" : "warn", detail: pubkey ? "已有 Ed25519 密钥" : "还没有 SSH 密钥" },
      { name: "dnat", level: running ? "ok" : "warn", detail: running ? "RATATOSKR_PREROUTING 链完整" : "DNAT 链不存在" },
    ],
    nat_check: (input) => {
      const proto = input?.proto === "tcp" ? "tcp" : "udp";
      const port = Number(input?.port) || 0;
      const mapped = `${PUBLIC_IP}:${41008}`;
      return {
        proto,
        local_port: port,
        answers: [
          [DEFAULT_STUN[0], mapped],
          [DEFAULT_STUN[1], mapped],
          [DEFAULT_STUN[2], "超时"],
        ],
        mapping: "independent",
        filtering: proto === "udp" ? "address_port" : "unknown",
        nat_type: proto === "udp" ? 3 : 0,
        mapped,
        summary: proto === "udp" ? "映射与目标无关，过滤与地址和端口有关：端口受限锥形 NAT。" : "TCP 只检测映射行为。",
      };
    },
    ssh_keygen: (input) => {
      if (pubkey && !input?.force) throw new BackendError("已有密钥；重新生成需要确认");
      pubkey = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(Date.now() % 100000)} ratatoskr@router`;
      return { pubkey };
    },
    ssh_import: (input) => {
      const key = String(input?.key ?? "");
      if (!/PRIVATE KEY/.test(key)) throw new BackendError("无法识别的私钥格式");
      pubkey = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI${fakeKey(key.length)} imported`;
      return { pubkey };
    },
    ssh_trust: (input) => {
      if (!pubkey) throw new BackendError("没有 SSH 密钥");
      const target = String(input?.target ?? "");
      const port = Number(input?.port) || 22;
      return {
        lines: [
          `已连接 ${target}，端口 ${port}`,
          `主机密钥：ssh-ed25519 SHA256:${fakeKey(target.length + port).slice(0, 43)}`,
          "已写入 known_hosts",
          "登录检查：成功",
        ],
      };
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
      config.rules.push({
        id, name: "NAS 网页（Lucky）", enabled: false, proto: "tcp", local_port: 41003, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "follow", host: "192.168.77.20", port: 0 },
        note: "", alerts: { mode: "global", channels: [] },
        steps: [
          step({ id: "hook", name: "Lucky 回调脚本", type: "script", stage: "publish", enabled: false, review: true, script: 'echo "$PUBLIC_ADDR" > /tmp/nas-addr\n' }),
        ],
      });
      return { imported: [id], skipped: [{ name: "IPv6 测试", reason: "不支持 IPv6 规则" }] };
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
      `${stamp(0)} 守护进程启动，版本 0.1.0`,
      `${stamp(1)} 读取配置：${config.rules.length} 条规则`,
      `${stamp(2)} 写入 DNAT 链 RATATOSKR_PREROUTING`,
    ];
    let s = 3;
    for (const rule of config.rules) {
      const m = mappings.get(rule.id);
      if (!rule.enabled || !m) continue;
      out.push(`${stamp(s++)} [${rule.id}] 本地 ${rule.proto} ${rule.local_port} 映射到 ${m.addr}`);
      const target = dnatTarget(rule, m.addr);
      if (target) out.push(`${stamp(s++)} [${rule.id}] DNAT → ${target}`);
      for (const a of rule.steps) if (a.enabled && !a.review) out.push(`${stamp(s++)} [${rule.id}] 步骤 ${a.id} 成功`);
    }
    for (let i = 0; i < 30; i++) out.push(`${stamp(60 + i * 300)} 自检：DNAT 链完整，FORWARD 接受`);
    return out;
  }

  function finish(rid, target, run) {
    try {
      results.set(rid, { v: 1, rid, target, state: "done", data: run() });
    } catch (error) {
      const message = error instanceof BackendError ? error.message : "内部错误";
      results.set(rid, { v: 1, rid, target, state: "error", error: { message } });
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
        throw new BackendError(app ? "这个连接不是 Plex" : "连接不存在");
      }));
      return;
    }
    const pin = { code: "K7QX", url: "https://plex.tv/link/?pin=K7QX", expires_in: 900 };
    later(1, () => results.set(rid, { v: 1, rid, target, state: "running", data: pin }));
    later(8, () => finish(rid, target, () => {
      app.device_key = "preview-device-key";
      app.token = "";
      return { linked: true };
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
  return server;
}

if (import.meta.main) {
  const server = createPreviewServer();
  server.listen(Number(process.env.PORT ?? 4173), "127.0.0.1", () => {
    console.log(`http://127.0.0.1:${server.address().port}/Module_ratatoskr.asp`);
  });
}
