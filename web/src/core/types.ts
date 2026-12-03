// Shapes of the page <-> router contract (docs/dev/ui-rpc.md). The Rust
// sources are the reference: crates/ratatoskr-core/src/{config,daemon,state,diag}.rs.

export type UiLang = "zh-CN" | "en";
export type UiMode = "dark" | "light" | "system";
export type Proto = "tcp" | "udp";
export type DnatMode = "none" | "fixed" | "follow";
export type When = "always" | "success" | "failure";

// Page-only bookkeeping lives in keys starting with `$`; stripMeta() drops them
// before a save. `$key` is a stable React key, `$orig` the ID (or header name)
// the item had when it was loaded, so secret paths can be traced.
export interface Meta {
  $key?: string;
  $orig?: string;
}

export interface Header extends Meta {
  name: string;
  value: string;
  secret: boolean;
}

export type ChannelKind =
  | { type: "bark"; server: string; key: string; group: string; sound: string; level: string; copy: string; icon: string }
  | { type: "telegram"; api: string; token: string; chat_id: string }
  | { type: "webhook"; url: string; method: string; headers: Header[]; body: string };

export type Channel = Meta & { id: string; name: string } & ChannelKind;
export type ChannelType = ChannelKind["type"];

export type ActionKind =
  | { type: "notify"; channel: string; when: When; title: string; body: string }
  | { type: "http"; method: string; url: string; headers: Header[]; body: string; expect: string }
  | { type: "gist"; gist_id: string; token: string; file: string; content: string; secret: string }
  | { type: "ssh"; host: string; port: number; user: string; command: string }
  | { type: "script"; script: string }
  | { type: "app"; app: string };

export type ActionType = ActionKind["type"];

export type Action = Meta & {
  id: string;
  name: string;
  enabled: boolean;
  port_sync: boolean;
  stop_on_failure: boolean;
  retries: number;
  timeout: number;
  review: boolean;
} & ActionKind;

export interface Dnat {
  mode: DnatMode;
  host: string;
  port: number;
}

export interface Rule extends Meta {
  id: string;
  name: string;
  enabled: boolean;
  proto: Proto;
  local_port: number;
  interface: string;
  stun_servers: string[];
  keepalive_hosts: string[];
  keepalive_interval: number;
  probe_interval: number;
  timeout: number;
  retry_interval: number;
  dnat: Dnat;
  note: string;
  /** False: this rule sends no global notifications. */
  notify: boolean;
  actions: Action[];
}

export interface General {
  wan_interface: string;
  stun_servers: string[];
  keepalive_hosts: string[];
  validate: boolean;
}

export type NotifyEvent = "update" | "failure" | "down" | "up";
export const NOTIFY_EVENTS: NotifyEvent[] = ["update", "failure", "down", "up"];

export interface Template {
  title: string;
  body: string;
}

export interface Notify {
  channels: string[];
  update: boolean;
  failure: boolean;
  down: boolean;
  up: boolean;
  /** Seconds, 60–86400. */
  down_after: number;
  templates: Record<NotifyEvent, Template>;
}

export type AppKind =
  | { type: "qbittorrent"; api_key: string; username: string; password: string }
  | { type: "plex"; token: string; device_key: string }
  | { type: "downloadstation"; username: string; password: string; tls_name: string; fingerprint: string };

/** A connection to a downstream app (ui-rpc.md §8). */
export type App = Meta & { id: string; name: string; url: string; interval: number } & AppKind;
export type AppType = AppKind["type"];
export const APP_TYPES: AppType[] = ["qbittorrent", "plex", "downloadstation"];

/** Progress of `plex_link`: the PIN to enter at plex.tv/link. */
export interface PlexPin {
  code: string;
  url: string;
  /** Seconds the PIN stays valid. */
  expires_in: number;
}

export interface Config {
  schema: number;
  general: General;
  notify: Notify;
  channels: Channel[];
  apps: App[];
  rules: Rule[];
}

export interface Issue {
  path: string;
  code: string;
}

export interface TemplateVars {
  notify: string[];
  url: string[];
  text: string[];
  gist: string[];
  shell: string[];
}

export interface LoadData {
  config: Config;
  secrets: string[];
  enabled: boolean;
  running: boolean;
  version: string;
  wan: string;
  ssh_pubkey: string | null;
  ui: { lang: "" | UiLang; mode: "" | UiMode };
  /** The router's LAN address for the setup guides; may be empty. */
  lan_ip: string;
  defaults: {
    stun_servers: string[];
    keepalive_hosts: string[];
    templates: Record<NotifyEvent, Template>;
    app_interval: Record<AppType, number>;
  };
  template_vars: TemplateVars;
}

export interface Mapping {
  addr: string;
  time: number;
}

export interface ActionResult {
  id: string;
  name: string;
  type: string;
  /** `ok`, `failed`, `skipped`. */
  status: string;
  message: string;
  attempts: number;
  ms: number;
  /** Failure class: `offline`, `auth`, `mismatch`, `setup` or empty. */
  class?: string;
}

export interface EventRecord {
  time: number;
  /** `mapped`, `changed`, `resync`, `retry`, `drift`. */
  kind: string;
  addr: string | null;
  old: string | null;
  ok: boolean;
  dnat: string | null;
  actions: ActionResult[];
  finished: number;
  /** What the global notification did (Chinese); empty without one. */
  notice?: string;
}

export interface RuleStatus {
  id: string;
  name: string;
  enabled: boolean;
  proto: Proto;
  local_port: number;
  /** `starting`, `mapped`, `failing`; empty when no session runs. */
  phase: string;
  mapped: string | null;
  servers: string[];
  last_probe: number;
  error: string;
  keepalive: string;
  busy: boolean;
  target_ok: boolean | null;
  since: number;
  dnat: string | null;
  history: Mapping[];
  last_event: EventRecord | null;
  /** Start of the current STUN outage; 0 when there is none. */
  down_since?: number;
  /** Grows with every session start. */
  session?: number;
}

export interface FwStatus {
  ok: boolean;
  message: string;
  checked: number;
  forwards: number;
  forward_dnat: boolean | null;
}

export interface Status {
  version: string;
  commit: string;
  pid: number;
  started: number;
  now: number;
  wan: string;
  clock: boolean;
  fw: FwStatus;
  rules: RuleStatus[];
  apps?: AppStatus[];
  notify?: { time: number; ok: boolean; message: string } | null;
}

export interface AppStatus {
  id: string;
  paused: boolean;
  reason: string;
  since: number;
  checked: number;
  port: number | null;
  error: string;
}

export type CheckStatus = "ok" | "warn" | "fail" | "skip";

export interface AppCheckItem {
  key: string;
  status: CheckStatus;
  code: string;
  params: Record<string, string | number>;
}

export interface AppCheck {
  items: AppCheckItem[];
  port: number | null;
  resumed: boolean;
}

export type StatusReply = { running: false } | { running: true; status: Status };

export interface SaveReply {
  saved: boolean;
  issues?: Issue[];
  reloaded?: boolean | string;
  /** The sessions the save started. */
  restarted?: Restarted[];
}

/** A session a save started, and the mapping saved before it. */
export interface Restarted {
  id: string;
  session: number;
  saved: string | null;
}

export interface Check {
  name: string;
  /** `ok`, `warn`, `error`. */
  level: string;
  detail: string;
}

export interface NatReport {
  proto: string;
  local_port: number;
  /** `[server, mapping or error]`. */
  answers: Array<[string, string]>;
  mapping: string;
  filtering: string;
  nat_type: number;
  mapped: string | null;
  summary: string;
}

export interface LuckyImportReply {
  imported: string[];
  skipped: Array<{ name: string; reason: string }>;
}
