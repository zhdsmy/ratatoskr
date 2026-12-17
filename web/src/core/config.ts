// Pure helpers for the configuration the page edits: page-only metadata,
// defaults for new items, IDs, secret paths (ui-rpc.md §4) and issue paths (§5).
import { translateOr, type MessageKey } from "../i18n/index.ts";
import type {
  App,
  AppType,
  Channel,
  ChannelType,
  Config,
  CustomType,
  Dnat,
  General,
  Header,
  Issue,
  Meta,
  Rule,
  Stage,
  Step,
  StepType,
  UiLang,
} from "./types.ts";

let keySeq = 0;
/** A React key for an item that has not been saved yet. */
export function newKey(): string {
  keySeq += 1;
  return `k${keySeq}`;
}

/**
 * Adds `$key`/`$orig` to every rule, step, channel, app and header of a loaded
 * config. Saved items are keyed by their persistent ID, so loading the same
 * config again keeps every row (and the editor in it) in place.
 */
export function annotate(config: Config): Config {
  const headers = (owner: string, list: Header[]) =>
    list.map((h, i) => ({ ...h, $key: `${owner}/h${i}:${h.name}`, $orig: h.name }));
  return {
    ...config,
    general: { ...config.general },
    apps: config.apps.map((app) => ({ ...app, $key: `app:${app.id}`, $orig: app.id })),
    channels: config.channels.map((ch) =>
      ch.type === "webhook"
        ? { ...ch, headers: headers(`ch:${ch.id}`, ch.headers), $key: `ch:${ch.id}`, $orig: ch.id }
        : { ...ch, $key: `ch:${ch.id}`, $orig: ch.id },
    ),
    rules: config.rules.map((rule) => ({
      ...rule,
      $key: `rule:${rule.id}`,
      $orig: rule.id,
      steps: rule.steps.map((a) => {
        const key = `rule:${rule.id}/step:${a.id}`;
        return a.type === "http"
          ? { ...a, headers: headers(key, a.headers), $key: key, $orig: a.id }
          : { ...a, $key: key, $orig: a.id };
      }),
    })),
  };
}

/**
 * `fresh` items with the `$key`s of the `draft` items they were saved from
 * (matched by ID), so an editor that adopts a reloaded item keeps its rows
 * and their open state.
 */
export function carryKeys<T extends Meta & { id: string }>(fresh: T[], draft: T[]): T[] {
  return fresh.map((item) => {
    const from = draft.find((d) => d.id === item.id);
    return from?.$key ? { ...item, $key: from.$key } : item;
  });
}

/** Drops page-only `$` keys, recursively. */
export function stripMeta<T>(value: T): T {
  return JSON.parse(JSON.stringify(value, (k, v) => (k.startsWith("$") ? undefined : v))) as T;
}

/** True when two items differ in anything that would be saved. */
export function differs(a: unknown, b: unknown): boolean {
  return JSON.stringify(stripMeta(a)) !== JSON.stringify(stripMeta(b));
}

// Mirrors `SessionKey` in crates/ratatoskr-core/src/daemon.rs: a change in
// any of these restarts the rule's STUN session. `autoWan` is the detected
// WAN interface (`load.auto_wan`), used where no interface is configured.
function sessionKey(rule: Rule, general: General, autoWan: string): string {
  const own = (list: string[], shared: string[]) => (list.length ? list : shared);
  return JSON.stringify([
    rule.proto,
    rule.local_port,
    rule.interface || general.wan_interface || autoWan,
    own(rule.stun_servers, general.stun_servers),
    own(rule.keepalive_hosts, general.keepalive_hosts),
    [rule.keepalive_interval, rule.probe_interval, rule.retry_interval].map((s) => Math.max(1, s)),
    rule.timeout,
    general.validate,
  ]);
}

/** Saved rules whose STUN session a save starts again: enabled, and before disabled or keyed differently. */
export function restartedRules(before: Config, after: Config, autoWan: string): Rule[] {
  return after.rules.filter((rule) => {
    const old = before.rules.find((r) => r.id === rule.id);
    return (
      rule.enabled &&
      old !== undefined &&
      (!old.enabled || sessionKey(old, before.general, autoWan) !== sessionKey(rule, after.general, autoWan))
    );
  });
}

/** Default ports of a `host[:port]` entry: STUN servers and TCP keepalive (HTTP) hosts. */
export const STUN_PORT = 3478;
export const KEEPALIVE_PORT = 80;

/**
 * `host[:port]` as `[host, port]`, null when it does not parse: the port is
 * decimal digits for 1–65535 (`def` when there is none); no IPv6 (`:`, `[`, `]`
 * in the host). Mirrors `split_host_port` in crates/ratatoskr-stun/src/net.rs.
 */
export function splitHostPort(s: string, def: number): [string, number] | null {
  const i = s.lastIndexOf(":");
  const port = i < 0 ? def : /^\d+$/.test(s.slice(i + 1)) ? Number(s.slice(i + 1)) : 0;
  const host = i < 0 ? s : s.slice(0, i);
  return host && port > 0 && port <= 65535 && !/[:[\]]/.test(host) ? [host, port] : null;
}

/**
 * The endpoint an entry names, for telling duplicates apart (net.rs `endpoint`):
 * the host trimmed, lower case, without one final dot; the port as a number.
 * `stun.example.com`, `STUN.example.com.:3478` and `stun.example.com:03478` are one
 * STUN endpoint; for keepalive hosts `host` is `host:80`.
 */
export function endpoint(s: string, def: number): string | null {
  const hp = splitHostPort(s.trim(), def);
  const host = hp?.[0].replace(/\.$/, "");
  return hp && host ? `${host.toLowerCase()}:${hp[1]}` : null;
}

/** A webhook with its own body that cannot tell a test apart: only the `X-Ratatoskr-Test` header marks it. */
export const unmarkedWebhook = (ch: Channel | undefined) =>
  ch?.type === "webhook" && ch.body.trim() !== "" && !/\{\{\s*is_test\s*\}\}/.test(ch.body);

export const ID_RE = /^[a-z0-9_-]{1,32}$/;

export function validId(id: string): boolean {
  return ID_RE.test(id);
}

/** An ID from a display name: lowercase ASCII letters, digits, `-`, `_`; others collapse to `-`. */
export function slugify(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/-{2,}/g, "-")
    .replace(/^[-_]+|[-_]+$/g, "")
    .slice(0, 32)
    .replace(/[-_]+$/g, "");
}

/** `base`, else `base-2`, `base-3`, … not in `taken`. */
export function uniqueId(base: string, taken: Iterable<string>, fallback: string): string {
  const used = new Set(taken);
  const root = base || fallback;
  if (!used.has(root)) return root;
  for (let n = 2; ; n++) {
    const suffix = `-${n}`;
    const id = root.slice(0, 32 - suffix.length) + suffix;
    if (!used.has(id)) return id;
  }
}

export function newRule(config: Config, proto: Rule["proto"] = "tcp"): Rule {
  const used = new Set(config.rules.map((r) => r.local_port));
  let port = 41000;
  while (used.has(port) && port < 65535) port++;
  return {
    $key: newKey(),
    id: uniqueId("", config.rules.map((r) => r.id), "rule"),
    name: "",
    enabled: false,
    proto,
    local_port: port,
    interface: "",
    stun_servers: [],
    keepalive_hosts: [],
    keepalive_interval: 25,
    probe_interval: 300,
    timeout: 3,
    retry_interval: 10,
    dnat: { mode: "none", host: "", port: 0 },
    note: "",
    alerts: { mode: "global", channels: [] },
    // With default channels, a new rule tells them about a new address.
    steps: config.notify.channels.length > 0 ? [newStep("notify", "notify", [])] : [],
  };
}

/**
 * A new step. `stage` matters for custom steps; built-in steps have a fixed
 * one. `ref` is the channel of a notify step (empty: the default channels)
 * or the connection of an app step.
 */
export function newStep(type: StepType, stage: Stage, taken: string[], ref = ""): Step {
  const common = {
    $key: newKey(),
    id: uniqueId(type, taken, type),
    name: "",
    enabled: true,
    stage,
    stop_on_failure: false,
    retries: 2,
    timeout: 20,
    review: false,
  };
  switch (type) {
    case "notify":
      return { ...common, type, stage: "notify", channel: ref, title: "", body: "" };
    case "http":
      return { ...common, type, method: "GET", url: "", headers: [], body: "", expect: "" };
    case "gist":
      return { ...common, type, stage: "publish", gist_id: "", token: "", file: "", content: "", secret: "" };
    case "ssh":
      return { ...common, type, host: "", port: 22, user: "root", command: "" };
    case "script":
      return { ...common, type, script: "" };
    case "app":
      // A failed port sync stops the rest by default.
      return { ...common, type, app: ref, stop_on_failure: stage === "sync" };
  }
}

/** `step` turned into a custom step of `type`; the fields all steps share stay. */
export function withCustomType(step: Step, type: CustomType): Step {
  if (step.type === type) return step;
  const { $key, $orig, id, name, enabled, stage, stop_on_failure, retries, timeout, review } = step;
  return { ...newStep(type, stage, []), $key, $orig, id, name, enabled, stop_on_failure, retries, timeout, review };
}

/** Moves step `i` past its neighbour in the same stage (`dir` -1 up, 1 down). */
export function moveStep(steps: Step[], i: number, dir: -1 | 1): Step[] {
  let j = i + dir;
  while (j >= 0 && j < steps.length && steps[j].stage !== steps[i].stage) j += dir;
  if (j < 0 || j >= steps.length) return steps;
  const copy = [...steps];
  [copy[i], copy[j]] = [copy[j], copy[i]];
  return copy;
}

/** `config` with channel `from` renamed to `to` (or dropped when `to` is null) wherever it is chosen. */
export function renameChannel(config: Config, from: string, to: string | null): Config {
  if (from === to) return config;
  const swap = (list: string[]) => list.flatMap((c) => (c === from ? (to === null ? [] : [to]) : [c]));
  return {
    ...config,
    notify: { ...config.notify, channels: swap(config.notify.channels) },
    rules: config.rules.map((r) => ({
      ...r,
      alerts: { ...r.alerts, channels: swap(r.alerts.channels) },
      // A step on a deleted channel stays, so the save names it.
      steps: r.steps.map((s) => (s.type === "notify" && s.channel === from && to !== null ? { ...s, channel: to } : s)),
    })),
  };
}

/** Display names of channels `ids`, joined with ` · `; empty when there are none. */
export function channelNames(config: Config | null, ids: string[]): string {
  return ids.map((id) => config?.channels.find((c) => c.id === id)?.name || id).join(" · ");
}

/** A step's name for the editor: its own, else its connection's, else its type. */
export function stepLabel(step: Step, config: Config | null, lang: UiLang): string {
  if (step.name) return step.name;
  if (step.type === "app") {
    const app = config?.apps.find((a) => a.id === step.app);
    if (app) return app.name || app.id;
  }
  return translateOr(lang, "step.type", step.type);
}

/** The channels a rule's system notifications go to, or "off". */
export function alertsText(rule: Rule, config: Config | null, t: (key: MessageKey) => string): string {
  const ids =
    rule.alerts.mode === "custom" ? rule.alerts.channels : rule.alerts.mode === "global" ? (config?.notify.channels ?? []) : [];
  return ids.length > 0 ? channelNames(config, ids) : t("rule.alerts.off");
}

// ---- references ------------------------------------------------------------

/** Is the reference live? Disabled rules or steps and steps awaiting review are not. */
export type RefState = "enabled" | "disabled" | "review";

/**
 * Who uses a channel:
 * - `explicit`: a notify step names it;
 * - `inherited`: a notify step without a channel, and it is a default channel;
 * - `alerts`: a rule's custom alert channels name it;
 * - `alertsDefault`: a rule's alerts follow the defaults, and it is one.
 */
export interface ChannelRef {
  rule: string;
  ruleName: string;
  step: string | null;
  kind: "explicit" | "inherited" | "alerts" | "alertsDefault";
  state: RefState;
}

function refState(rule: Rule, step?: Step): RefState {
  if (!rule.enabled || (step && !step.enabled)) return "disabled";
  return step?.review ? "review" : "enabled";
}

export function channelRefs(config: Config, id: string): ChannelRef[] {
  const isDefault = config.notify.channels.includes(id);
  const out: ChannelRef[] = [];
  for (const rule of config.rules) {
    const base = { rule: rule.id, ruleName: rule.name || rule.id };
    for (const step of rule.steps) {
      if (step.type !== "notify") continue;
      if (step.channel === id) out.push({ ...base, step: step.id, kind: "explicit", state: refState(rule, step) });
      else if (step.channel === "" && isDefault) out.push({ ...base, step: step.id, kind: "inherited", state: refState(rule, step) });
    }
    if (rule.alerts.mode === "custom" && rule.alerts.channels.includes(id)) {
      out.push({ ...base, step: null, kind: "alerts", state: refState(rule) });
    } else if (rule.alerts.mode === "global" && isDefault) {
      out.push({ ...base, step: null, kind: "alertsDefault", state: refState(rule) });
    }
  }
  return out;
}

/**
 * What removing channel `id` from the defaults (or deleting it) breaks.
 * `blocking` must be changed first: for a delete every step and custom alert
 * that names it, and for the last default whatever follows the defaults;
 * unchecking the last default blocks only notify steps that inherit it.
 */
export function channelImpact(config: Config, id: string, deleting: boolean): { refs: ChannelRef[]; blocking: ChannelRef[] } {
  const refs = channelRefs(config, id);
  const lastDefault = config.notify.channels.length === 1 && config.notify.channels[0] === id;
  const blocking = refs.filter((r) => {
    if (r.kind === "explicit" || r.kind === "alerts") return deleting;
    return lastDefault && (r.kind === "inherited" || deleting);
  });
  return { refs, blocking };
}

/** The channels a rule's notify step (or, with `step` null, its system alerts) reaches. */
export function receivers(config: Config, rule: Rule, step: Step | null): string[] {
  let ids: string[];
  if (step) ids = step.type !== "notify" ? [] : step.channel ? [step.channel] : config.notify.channels;
  else ids = rule.alerts.mode === "off" ? [] : rule.alerts.mode === "custom" ? rule.alerts.channels : config.notify.channels;
  return ids.filter((id) => config.channels.some((c) => c.id === id));
}

/** A notify step (`step` set) or a rule's system alerts that reach fewer channels. */
export interface ReceiverChange {
  rule: string;
  ruleName: string;
  step: string | null;
  state: RefState;
  lost: string[];
  /** What it still reaches; empty: nothing. */
  left: string[];
}

/** Notify steps and system alerts of saved rules that reach fewer channels in `after` than in `before`. */
export function receiverChanges(before: Config, after: Config): ReceiverChange[] {
  const out: ReceiverChange[] = [];
  for (const rule of after.rules) {
    const old = before.rules.find((r) => r.id === rule.id);
    if (!old) continue;
    const pairs: Array<[Step | null, Step | null]> = [[null, null]];
    for (const step of rule.steps) {
      const was = old.steps.find((x) => x.id === step.id);
      if (step.type === "notify" && was) pairs.push([step, was]);
    }
    for (const [now, was] of pairs) {
      const left = receivers(after, rule, now);
      const lost = receivers(before, old, was).filter((id) => !left.includes(id));
      if (lost.length > 0) {
        out.push({ rule: rule.id, ruleName: rule.name || rule.id, step: now?.id ?? null, state: refState(rule, now ?? undefined), lost, left });
      }
    }
  }
  return out;
}

/** App steps that use connection `id`. */
export function appRefs(config: Config, id: string): Array<{ rule: string; ruleName: string; step: string; state: RefState }> {
  return config.rules.flatMap((rule) =>
    rule.steps
      .filter((s) => s.type === "app" && s.app === id)
      .map((s) => ({ rule: rule.id, ruleName: rule.name || rule.id, step: s.id, state: refState(rule, s) })),
  );
}

export function newChannel(type: ChannelType, taken: string[]): Channel {
  const base = { $key: newKey(), id: uniqueId(type, taken, type), name: "" };
  switch (type) {
    case "bark":
      return { ...base, type, server: "https://api.day.app", key: "", group: "", sound: "", level: "", copy: "", icon: "" };
    case "telegram":
      return { ...base, type, api: "https://api.telegram.org", token: "", chat_id: "" };
    case "webhook":
      return { ...base, type, url: "", method: "POST", headers: [], body: "" };
  }
}

export function newApp(type: AppType, taken: string[], interval: number): App {
  const base = { $key: newKey(), id: uniqueId(type === "downloadstation" ? "ds" : type, taken, "app"), name: "", interval };
  switch (type) {
    case "qbittorrent":
      return { ...base, type, url: "http://", api_key: "", username: "", password: "" };
    case "plex":
      return { ...base, type, url: "http://", token: "", device_key: "" };
    case "downloadstation":
      return { ...base, type, url: "https://", username: "", password: "", tls_name: "", fingerprint: "" };
  }
}

/** Listening apps need DNAT `follow`; publishing apps (Plex) need `fixed`. */
export function appDnatMode(type: AppType): "follow" | "fixed" {
  return type === "plex" ? "fixed" : "follow";
}

/** The DNAT a rule needs for connection `app`: its mode, and the app's LAN host and (fixed) port, else what `dnat` has. */
export function dnatForApp(app: App, dnat: Dnat): Dnat {
  const mode = appDnatMode(app.type);
  const target = urlHostPort(app.url);
  const host = target && isLanIpv4(target.host) ? target.host : dnat.host;
  return { mode, host, port: mode === "fixed" ? (target?.port ?? dnat.port) : 0 };
}

/** Listening apps sync the port before DNAT; publishing apps (Plex) publish it after. */
export function appStage(type: AppType): "sync" | "publish" {
  return type === "plex" ? "publish" : "sync";
}

/** Host and port of a connection URL; the port falls back to the scheme default. */
export function urlHostPort(url: string): { host: string; port: number } | null {
  const m = /^(https?):\/\/(\[[^\]]*\]|[^/:?#]+)(?::(\d{1,5}))?/i.exec(url.trim());
  if (!m) return null;
  const port = m[3] ? Number(m[3]) : m[1].toLowerCase() === "https" ? 443 : 80;
  return { host: m[2], port };
}

/** Private IPv4 (10/8, 172.16/12, 192.168/16), the only DNAT hosts the backend accepts. */
export function isLanIpv4(host: string): boolean {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (!m || m.slice(1).some((x) => Number(x) > 255 || (x.length > 1 && x.startsWith("0")))) return false;
  const [a, b] = [Number(m[1]), Number(m[2])];
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
}

/** A new rule prefilled from a connection (PLAN §4.6 "从连接创建规则"). */
export function ruleFromApp(config: Config, app: App): Rule {
  const rule = newRule(config, "tcp");
  const target = urlHostPort(app.url);
  const mode = appDnatMode(app.type);
  const name = app.name || app.id;
  return {
    ...rule,
    id: uniqueId(slugify(name), config.rules.map((r) => r.id), "rule"),
    name,
    dnat: {
      mode,
      host: target && isLanIpv4(target.host) ? target.host : "",
      port: mode === "fixed" ? (target?.port ?? 0) : 0,
    },
    steps: [{ ...newStep("app", appStage(app.type), [], app.id), id: appStage(app.type) }, ...rule.steps],
  };
}

export function newHeader(): Header {
  return { $key: newKey(), name: "", value: "", secret: false };
}

// ---- secrets ------------------------------------------------------------

/** One secret field of an item: the path it has now and the path it had when loaded. */
export interface SecretRef {
  /** Field name inside the item, or `headers.<index>.value`. */
  field: string;
  path: string;
  origPath: string | null;
}

function headerRefs(base: string, origBase: string | null, headers: Header[]): SecretRef[] {
  return headers.flatMap((h, i) =>
    h.secret
      ? [{
          field: `headers.${i}.value`,
          path: `${base}/headers/${h.name}`,
          origPath: origBase !== null && h.$orig !== undefined ? `${origBase}/headers/${h.$orig}` : null,
        }]
      : [],
  );
}

export function channelSecrets(ch: Channel): SecretRef[] {
  const base = `channels/${ch.id}`;
  const orig = ch.$orig !== undefined ? `channels/${ch.$orig}` : null;
  const one = (field: string): SecretRef => ({ field, path: `${base}/${field}`, origPath: orig && `${orig}/${field}` });
  switch (ch.type) {
    case "bark":
      return [one("key")];
    case "telegram":
      return [one("token")];
    case "webhook":
      return [one("url"), ...headerRefs(base, orig, ch.headers)];
  }
}

export function stepSecrets(rule: Rule, step: Step): SecretRef[] {
  const base = `rules/${rule.id}/steps/${step.id}`;
  const orig = rule.$orig !== undefined && step.$orig !== undefined ? `rules/${rule.$orig}/steps/${step.$orig}` : null;
  switch (step.type) {
    case "gist":
      return ["token", "secret"].map((field) => ({ field, path: `${base}/${field}`, origPath: orig && `${orig}/${field}` }));
    case "http":
      return headerRefs(base, orig, step.headers);
    default:
      return [];
  }
}

/** Fields that hold a stored secret, per connection type. */
const SECRET_FIELDS: Record<AppType, string[]> = {
  qbittorrent: ["api_key", "password"],
  plex: ["token", "device_key"],
  downloadstation: ["password"],
};

/** Secret fields of a connection, in the order of `SECRET_FIELDS`. */
export function appSecrets(app: App): SecretRef[] {
  return SECRET_FIELDS[app.type].map((field) => ({
    field,
    path: `apps/${app.id}/${field}`,
    origPath: app.$orig !== undefined ? `apps/${app.$orig}/${field}` : null,
  }));
}

/** How a connection gets access to its app. */
export type AppAuth = "api_key" | "login" | "whitelist" | "plex_tv" | "network" | "token";

/** The methods each type offers; the first is the default for a new connection. */
export const APP_AUTHS: Record<AppType, AppAuth[]> = {
  qbittorrent: ["api_key", "login", "whitelist"],
  plex: ["plex_tv", "network", "token"],
  downloadstation: ["login"],
};

/** Fields a method uses; the type's other access fields are emptied on save. */
const AUTH_FIELDS: Record<AppAuth, string[]> = {
  api_key: ["api_key"],
  login: ["username", "password"],
  whitelist: [],
  // The token stays until `plex_link` has stored a device key: the backend
  // prefers the key, and a failed or abandoned link keeps the old access.
  plex_tv: ["device_key", "token"],
  network: [],
  token: ["token"],
};
const ACCESS_FIELDS: Record<AppType, string[]> = {
  qbittorrent: ["api_key", "username", "password"],
  plex: ["token", "device_key"],
  downloadstation: [],
};

/** A string field of a connection by name; "" when the type has none. */
export function appField(app: App, field: string): string {
  const value = (app as unknown as Record<string, unknown>)[field];
  return typeof value === "string" ? value : "";
}

/** The method a saved connection uses, from what it has stored. */
export function appAuth(app: App, saved: ReadonlySet<string>): AppAuth {
  if (app.$orig === undefined) return APP_AUTHS[app.type][0];
  const has = (field: string) => appField(app, field) !== "" || saved.has(`apps/${app.$orig}/${field}`);
  switch (app.type) {
    case "qbittorrent":
      return has("api_key") ? "api_key" : app.username ? "login" : "whitelist";
    case "plex":
      return has("device_key") ? "plex_tv" : has("token") ? "token" : "network";
    case "downloadstation":
      return "login";
  }
}

/**
 * A connection as saved with `auth`: the other methods' fields emptied, and
 * their stored secrets added to `clear`.
 */
export function withAuth(app: App, auth: AppAuth, clear: ReadonlySet<string>): [App, Set<string>] {
  const drop = new Set(clear);
  const next: Record<string, unknown> = { ...app };
  for (const field of ACCESS_FIELDS[app.type]) {
    if (AUTH_FIELDS[auth].includes(field)) continue;
    next[field] = "";
    if (field !== "username") drop.add(`apps/${app.id}/${field}`);
  }
  return [next as unknown as App, drop];
}

/**
 * How a secret field should look:
 * - `saved`: a value is stored under the current path; blank keeps it.
 * - `moved`: a value was stored, but an ID or header name changed, so it must be typed again.
 * - `cleared`: the user pressed Clear; the save removes it.
 * - `empty`: nothing stored.
 */
export type SecretState = "saved" | "moved" | "cleared" | "empty";

export function secretState(ref: SecretRef, saved: ReadonlySet<string>, clear: ReadonlySet<string>): SecretState {
  if (ref.origPath !== null && saved.has(ref.origPath)) {
    if (ref.origPath !== ref.path) return "moved";
    return clear.has(ref.path) ? "cleared" : "saved";
  }
  return "empty";
}

/** The `clear` list for a save: only paths that still exist and were stored. */
export function clearList(clear: ReadonlySet<string>, saved: ReadonlySet<string>): string[] {
  return [...clear].filter((p) => saved.has(p)).sort();
}

/**
 * The `fresh` list for a save (ui-rpc.md §4): entities that must not inherit
 * a stored secret. That is every entity new in this edit, renamed, or of
 * another type than the saved one at its path, so no ID swap or reuse can
 * pick up another entity's secret.
 */
export function freshList(saved: Config, next: Config): string[] {
  const out = new Set<string>();
  const check = <T extends Meta & { id: string; type?: string }>(prefix: string, before: T[], after: T[]) => {
    for (const item of after) {
      const old = before.find((b) => b.id === item.id);
      const same = item.$orig === item.id && old !== undefined && (old.type === undefined || old.type === item.type);
      if (!same) out.add(`${prefix}/${item.id}`);
    }
  };
  check("channels", saved.channels, next.channels);
  check("apps", saved.apps, next.apps);
  check("rules", saved.rules, next.rules);
  for (const rule of next.rules) {
    if (out.has(`rules/${rule.id}`)) continue;
    const old = saved.rules.find((r) => r.id === rule.id);
    check(`rules/${rule.id}/steps`, old?.steps ?? [], rule.steps);
  }
  return [...out].sort();
}

/**
 * Secret header rows for a save (ui-rpc.md §4), by their path
 * `<owner>/headers/<name>`: `keep` holds rows loaded with a stored value
 * and still blank under their loaded name and owner, so the stored value
 * stays; `fresh` holds rows added in this edit, so a row added under the
 * name of a removed one never inherits its value. A renamed stored row
 * is in `renamed`: the backend asks for its value again (`secret_reenter`).
 * Rows are matched by name, so a reorder keeps every value.
 */
export function headerRows(next: Config, saved: ReadonlySet<string>, clear: readonly string[]) {
  const renamed: string[] = [];
  const keep: string[] = [];
  const fresh: string[] = [];
  const scan = (owner: string, same: boolean, headers: Header[]) => {
    for (const h of headers) {
      const path = `${owner}/headers/${h.name}`;
      if (!h.secret) continue;
      if (h.$orig === undefined || !saved.has(`${owner}/headers/${h.$orig}`)) fresh.push(path);
      else if (same && h.$orig !== h.name && h.value === "" && !clear.includes(path)) renamed.push(path);
      else if (same && h.$orig === h.name && h.value === "" && saved.has(path) && !clear.includes(path)) keep.push(path);
    }
  };
  for (const ch of next.channels) if (ch.type === "webhook") scan(`channels/${ch.id}`, ch.$orig === ch.id, ch.headers);
  for (const r of next.rules) {
    for (const a of r.steps) {
      if (a.type === "http") scan(`rules/${r.id}/steps/${a.id}`, r.$orig === r.id && a.$orig === a.id, a.headers);
    }
  }
  return { keep: keep.sort(), fresh: fresh.sort(), renamed: renamed.sort() };
}

// ---- issues ---------------------------------------------------------------

/** Issues under `prefix` (e.g. `rules.2`), keyed by the rest of the path. */
export function issuesUnder(issues: Issue[], prefix: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  const head = prefix ? prefix + "." : "";
  for (const issue of issues) {
    if (prefix && issue.path !== prefix && !issue.path.startsWith(head)) continue;
    const rest = issue.path === prefix ? "" : issue.path.slice(head.length);
    const list = out.get(rest) ?? [];
    // A template issue keeps its line: `code#line`.
    list.push(issue.line ? `${issue.code}#${issue.line}` : issue.code);
    out.set(rest, list);
  }
  return out;
}

/** Issues whose path is `field` or an item of it (`field.<n>`), as `[itemIndex|null, code]`. */
export function fieldIssues(map: Map<string, string[]>, field: string): Array<[number | null, string]> {
  const out: Array<[number | null, string]> = [];
  for (const [path, codes] of map) {
    if (path === field) {
      for (const c of codes) out.push([null, c]);
    } else if (path.startsWith(field + ".")) {
      const rest = path.slice(field.length + 1);
      if (/^\d+$/.test(rest)) for (const c of codes) out.push([Number(rest), c]);
    }
  }
  return out;
}

/** The paths an editor shows next to its fields are removed; the rest is listed by the save button. */
export function unclaimed(issues: Issue[], claimed: (path: string) => boolean): Issue[] {
  return issues.filter((i) => !claimed(i.path));
}

/** True when a number in `value` is not finite: a number field holds text that is not a valid number. */
export function hasInvalidNumber(value: unknown): boolean {
  if (typeof value === "number") return !Number.isFinite(value);
  if (Array.isArray(value)) return value.some(hasInvalidNumber);
  if (typeof value === "object" && value !== null) return Object.values(value).some(hasInvalidNumber);
  return false;
}

/** Parses a textarea with one entry per line. */
export function lines(text: string): string[] {
  return text
    .split("\n")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}
