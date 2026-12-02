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
  | { type: "bark"; server: string; key: string; group: string; sound: string; level: string }
  | { type: "telegram"; api: string; token: string; chat_id: string }
  | { type: "webhook"; url: string; method: string; headers: Header[]; body: string };

export type Channel = Meta & { id: string; name: string } & ChannelKind;
export type ChannelType = ChannelKind["type"];

export type ActionKind =
  | { type: "notify"; channel: string; when: When; title: string; body: string }
  | { type: "http"; method: string; url: string; headers: Header[]; body: string; expect: string }
  | { type: "gist"; gist_id: string; token: string; file: string; content: string }
  | { type: "ssh"; host: string; port: number; user: string; command: string }
  | { type: "script"; script: string };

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
  actions: Action[];
}

export interface General {
  wan_interface: string;
  stun_servers: string[];
  keepalive_hosts: string[];
  validate: boolean;
}

export interface Config {
  schema: number;
  general: General;
  channels: Channel[];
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
  defaults: { stun_servers: string[]; keepalive_hosts: string[] };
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
}

export interface EventRecord {
  time: number;
  /** `mapped`, `changed`, `resync`. */
  kind: string;
  addr: string | null;
  old: string | null;
  ok: boolean;
  dnat: string | null;
  actions: ActionResult[];
  finished: number;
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
}

export type StatusReply = { running: false } | { running: true; status: Status };

export interface SaveReply {
  saved: boolean;
  issues?: Issue[];
  reloaded?: boolean | string;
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
