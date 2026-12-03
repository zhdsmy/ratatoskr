// Pure helpers for the configuration the page edits: page-only metadata,
// defaults for new items, IDs, secret paths (ui-rpc.md §4) and issue paths (§5).
import type {
  App,
  AppType,
  Channel,
  ChannelType,
  Config,
  CustomType,
  General,
  Header,
  Issue,
  Rule,
  Stage,
  Step,
  StepType,
} from "./types.ts";

let keySeq = 0;
export function newKey(): string {
  keySeq += 1;
  return `k${keySeq}`;
}

/** Adds `$key`/`$orig` to every rule, step, channel, app and header of a loaded config. */
export function annotate(config: Config): Config {
  const headers = (list: Header[]) => list.map((h) => ({ ...h, $key: newKey(), $orig: h.name }));
  return {
    ...config,
    general: { ...config.general },
    apps: config.apps.map((app) => ({ ...app, $key: newKey(), $orig: app.id })),
    channels: config.channels.map((ch) =>
      ch.type === "webhook"
        ? { ...ch, headers: headers(ch.headers), $key: newKey(), $orig: ch.id }
        : { ...ch, $key: newKey(), $orig: ch.id },
    ),
    rules: config.rules.map((rule) => ({
      ...rule,
      $key: newKey(),
      $orig: rule.id,
      steps: rule.steps.map((a) =>
        a.type === "http"
          ? { ...a, headers: headers(a.headers), $key: newKey(), $orig: a.id }
          : { ...a, $key: newKey(), $orig: a.id },
      ),
    })),
  };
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
// any of these restarts the rule's STUN session.
function sessionKey(rule: Rule, general: General, wan: string): string {
  const own = (list: string[], shared: string[]) => (list.length ? list : shared);
  return JSON.stringify([
    rule.proto,
    rule.local_port,
    rule.interface || general.wan_interface || wan,
    own(rule.stun_servers, general.stun_servers),
    own(rule.keepalive_hosts, general.keepalive_hosts),
    [rule.keepalive_interval, rule.probe_interval, rule.retry_interval].map((s) => Math.max(1, s)),
    rule.timeout,
    general.validate,
  ]);
}

/** Saved rules whose STUN session a save starts again: enabled, and before disabled or keyed differently. */
export function restartedRules(before: Config, after: Config, wan: string): Rule[] {
  return after.rules.filter((rule) => {
    const old = before.rules.find((r) => r.id === rule.id);
    return (
      rule.enabled &&
      old !== undefined &&
      (!old.enabled || sessionKey(old, before.general, wan) !== sessionKey(rule, after.general, wan))
    );
  });
}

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
  plex_tv: ["device_key"],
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

// ---- issues ---------------------------------------------------------------

/** Issues under `prefix` (e.g. `rules.2`), keyed by the rest of the path. */
export function issuesUnder(issues: Issue[], prefix: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  const head = prefix ? prefix + "." : "";
  for (const issue of issues) {
    if (prefix && issue.path !== prefix && !issue.path.startsWith(head)) continue;
    const rest = issue.path === prefix ? "" : issue.path.slice(head.length);
    const list = out.get(rest) ?? [];
    list.push(issue.code);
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

/** Parses a textarea with one entry per line. */
export function lines(text: string): string[] {
  return text
    .split("\n")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}
