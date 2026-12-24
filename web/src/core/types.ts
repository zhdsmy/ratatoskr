// Shapes of the page <-> router contract (docs/dev/ui-rpc.md). The Rust
// sources are the reference: crates/ratatoskr-core/src/{config,daemon,state,diag}.rs.

export type UiLang = "zh-CN" | "en";
export type UiMode = "dark" | "light" | "system";
export type Proto = "tcp" | "udp";
export type DnatMode = "none" | "fixed" | "follow";
/** Stages a step can be in; DNAT is the system step between sync and publish. */
export type Stage = "sync" | "publish" | "notify";
export const STAGES: Stage[] = ["sync", "publish", "notify"];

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

export type StepKind =
  /** `channel` empty: the default channels; empty title/body: the success template. */
  | { type: "notify"; channel: string; title: string; body: string }
  | { type: "http"; method: string; url: string; headers: Header[]; body: string; expect: string }
  | { type: "gist"; gist_id: string; token: string; file: string; content: string; secret: string }
  | { type: "ssh"; host: string; port: number; user: string; command: string }
  | { type: "script"; script: string }
  | { type: "app"; app: string };

export type StepType = StepKind["type"];
/** Custom steps: the user picks one of these and a stage. */
export type CustomType = "http" | "ssh" | "script";
export const CUSTOM_TYPES: CustomType[] = ["http", "ssh", "script"];

export type Step = Meta & {
  id: string;
  name: string;
  enabled: boolean;
  stage: Stage;
  stop_on_failure: boolean;
  retries: number;
  timeout: number;
  review: boolean;
} & StepKind;

export type AlertMode = "global" | "custom" | "off";

/** Who gets the rule's failure and STUN notifications. */
export interface Alerts {
  mode: AlertMode;
  /** `custom` only. */
  channels: string[];
}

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
  alerts: Alerts;
  steps: Step[];
}

export interface General {
  wan_interface: string;
  stun_servers: string[];
  keepalive_hosts: string[];
  validate: boolean;
}

/** `success`: the template of notify steps and of the recovery after a failure. */
export type NotifyEvent = "success" | "failure" | "down" | "up";
export const NOTIFY_EVENTS: NotifyEvent[] = ["success", "failure", "down", "up"];

export interface Template {
  title: string;
  body: string;
}

export interface Notify {
  /** The default channels. */
  channels: string[];
  /** Failure and recovery. */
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
  /** Template issues: the 1-based line. */
  line?: number;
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
  /** Opaque version of the config file (compare for equality only); sent back as `base_version`. */
  config_version: string;
  secrets: string[];
  /** Script steps whose text was left out: every one with a text (`rules/<id>/steps/<id>/script`). */
  redacted?: string[];
  /** Every script step: its path, stored size and review state; `load` never carries script text. */
  scripts?: ScriptInfo[];
  enabled: boolean;
  running: boolean;
  version: string;
  /** The WAN interface in use: the configured one, else the detected one. */
  wan: string;
  /** Always the detected WAN interface. */
  auto_wan: string;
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

export interface StepResult {
  id: string;
  name: string;
  /** A step type, or `dnat` for the DNAT switch. */
  type: string;
  /** `sync`, `dnat`, `publish`, `notify`; empty in events from before 0.4.0. */
  stage: string;
  /** `ok`, `failed`, `skipped`; a notify step is `pending` (reason `sending` or `interrupted`) until its channels answer. */
  status: string;
  message: string;
  attempts: number;
  ms: number;
  /** Failure class: `offline`, `auth`, `mismatch`, `setup` or empty. */
  class?: string;
  /** Why it was skipped or failed (ui-rpc.md §8). */
  reason?: string;
  /** DNAT results: `none`, `fixed`, `follow`. */
  dnat_mode?: string;
  /** DNAT results: the confirmed or kept target. */
  target?: string;
  /** `ms` and `attempts` were measured. */
  timed?: boolean;
  /** Structured data for the reason text: `target`, or a notify step's `sent` and `failed`. */
  params?: { target?: string; sent?: string[]; pending?: string[]; total?: number; attempts?: Record<string, number>; failed?: Array<{ id: string; error: string; code?: string }> };
}

export interface ChannelDelivery {
  id: string;
  /** `pending`, `delivered`, `failed`. */
  state: string;
  attempts: number;
  /** Failed or not sent: `send_failed`, `spawn_failed`, `gone`, `retargeted`, `not_eligible`, `expired`, `stale`, `outbox_full`. */
  code?: string;
  /** Chinese detail without secrets. */
  detail?: string;
}

/** One system notification of an event. */
export interface NoticeDelivery {
  /** `failure`, `success` (recovery), `up` (STUN back). */
  kind: string;
  /** `queued`, `delivered`, `partial`, `failed`, `merged`, `skipped`. */
  state: string;
  /** `skipped` only: `offline_deferred`, `duplicate`, `no_receipt`, `not_eligible`. */
  reason?: string;
  merged: string[];
  channels: ChannelDelivery[];
}

export interface EventRecord {
  /** Grows with every event of any rule; 0 in events from before 0.5.0. */
  seq?: number;
  gen?: number;
  /** Grows when the record changes after it was saved. */
  rev?: number;
  time: number;
  /** `mapped`, `changed`, `resync`, `retry`, `drift`, `repair`. */
  kind: string;
  addr: string | null;
  old: string | null;
  ok: boolean;
  /** In stage order; the DNAT switch is the step `dnat`. */
  steps: StepResult[];
  finished: number;
  /** Legacy summary of the global notification (Chinese); proves no delivery. */
  notice?: string;
  /** The rule as it was when the event ran; empty in old events. */
  proto?: string;
  local_port?: number;
  dnat_mode?: string;
  /** `default`, `off` or `custom:<n>`. */
  alerts?: string;
  notice_delivery?: NoticeDelivery[];
}

export interface Quorum {
  need: number;
  servers: number;
  warning: string;
}

export interface RuleStatus {
  id: string;
  name: string;
  enabled: boolean;
  proto: Proto;
  local_port: number;
  /** `starting`, `mapped`, `failing`, `conflict`, `error`; empty when no session runs. */
  phase: string;
  /** The session's newest mapping; only valid in phase `mapped`. */
  mapped: string | null;
  /** The mapping the session holds now; null unless phase `mapped`. */
  current?: string | null;
  /** The last saved mapping; it may no longer hold. */
  last_mapped?: string | null;
  servers: string[];
  last_probe: number;
  error: string;
  keepalive: string;
  busy: boolean;
  target_ok: boolean | null;
  /** When `target_ok` was tried; 0 when never (and for UDP). */
  target_checked?: number;
  since: number;
  dnat: string | null;
  history: Mapping[];
  last_event: EventRecord | null;
  /** The seq of the rule's newest event; 0 when none. */
  last_seq?: number;
  /** What the newest mapping report led to (ui-rpc.md §8). */
  trigger?: string;
  quorum?: Quorum;
  /** Start of the current STUN outage; 0 when there is none. */
  down_since?: number;
  /** Grows with every session start. */
  session?: number;
  /** Grows when the rule's events are added or updated. */
  history_rev?: number;
  /** Phase `conflict` only: `self` (the old session is ending) or `external`. */
  conflict?: string;
}

export interface FwStatus {
  ok: boolean;
  message: string;
  /** Rules above our jump that may catch the traffic first. */
  warnings?: string[];
  checked: number;
  forwards: number;
  forward_dnat: boolean | null;
  /** Why FORWARD could not be judged. */
  forward_detail?: string;
}

export interface PersistStatus {
  ok: boolean;
  message: string;
  /** Why the daemon started without its saved state; empty when it did not. */
  degraded: string;
  /** Even the copy of the unreadable state failed: the daemon no longer writes state.json. */
  quarantine_failed?: boolean;
  /** System notifications held back until the state is saved. */
  held?: number;
}

export interface Delivery {
  id: string;
  state: string;
  attempts: number;
  /** Failed or not sent; see ChannelDelivery.code. */
  code?: string;
  error: string;
}

export interface NoticeStatus {
  time: number;
  ok: boolean;
  message: string;
  kind?: string;
  channels?: Delivery[];
}

export interface Status {
  version: string;
  commit: string;
  pid: number;
  /** Random for each daemon start. */
  boot_id?: string;
  /** Grows with every snapshot of one daemon start. */
  snapshot_seq?: number;
  /** `starting`, `running`, `stopping`. */
  phase?: string;
  started: number;
  now: number;
  wan: string;
  clock: boolean;
  fw: FwStatus;
  persist?: PersistStatus;
  rules: RuleStatus[];
  apps?: AppStatus[];
  notify?: NoticeStatus | null;
}

export interface AppStatus {
  id: string;
  paused: boolean;
  reason: string;
  since: number;
  pause_gen?: number;
  checked: number;
  port: number | null;
  /** Where `port` came from: `api`, `tcp`, or empty. */
  source?: string;
  error: string;
  /** The last TCP check of the DNAT target: 0 and null when never. */
  tcp_checked?: number;
  tcp_ok?: boolean | null;
  next_due?: number;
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
  /** Another writer changed the config since `base_version`. */
  conflict?: boolean;
  code?: string;
  /** The version now on disk. */
  config_version?: string;
  issues?: Issue[];
  reloaded?: boolean | string;
  /** Set when `reloaded` is an error. */
  reload_code?: string;
  /** The sessions the save started. */
  restarted?: Restarted[];
}

/** A session a save started, and the mapping saved before it. */
export interface Restarted {
  id: string;
  session: number;
  saved: string | null;
  /** The newest event seq at the reload: this session's events come after. */
  seq?: number;
}

/** Reply of `enable` and `disable`. */
export interface ToggleReply {
  enabled: boolean;
  running: boolean;
  /** `running`, `starting`, `stopped`, `unknown`. */
  daemon?: string;
  watchdog?: boolean | null;
  fw_cleared?: boolean;
  ok?: boolean;
  code?: string;
}

/** `ssh_trust` without a fingerprint: the host key to compare. */
export interface TrustProbe {
  stage: "probe";
  host: string;
  port: number;
  fingerprints: string[];
  lines: string[];
}

/** `ssh_trust` with a fingerprint: the key was recorded. */
export interface TrustDone {
  stage: "trusted";
  host: string;
  port: number;
  fingerprint: string;
  login: boolean;
  error: string;
}

/** `reloaded` of `import_lucky` and `plex_link`. */
export type Reloaded = boolean | { error: string; code?: string };

export interface PlexLinkReply {
  linked: boolean;
  config_version?: string;
  reloaded?: Reloaded;
}

/** What `load` tells about a script step instead of its text. */
export interface ScriptInfo {
  path: string;
  /** Bytes stored; 0: none. */
  size: number;
  review: boolean;
}

/** `test_step` or `test_channel` refused: the config is not the version the page confirmed. Nothing ran. */
export interface TestRefused {
  conflict: true;
  /** `version_required` or `config_conflict`. */
  code: string;
  config_version: string;
}

/** Reply of `test_channel`. */
export type ChannelTestReply = { sent: true; message: string } | (TestRefused & { sent: false });

/** Reply of `inspect_step`. */
export interface InspectReply {
  config_version: string;
  script: string;
  review: boolean;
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
  /** Why `filtering` is `unsupported` or `unknown` (Chinese). */
  filtering_detail?: string;
  summary: string;
}

/** One device on the LAN (ui-rpc.md `lan_hosts`, lan.rs `Host`). */
export interface LanHost {
  ip: string;
  /** Empty when the router knows no name for the device. */
  name: string;
  /** In the ARP table now. */
  online: boolean;
}

export interface LuckyImportReply {
  imported: string[];
  skipped: Array<{ name: string; reason: string }>;
  /** Rules found in the export. */
  found?: number;
  /** Rules over the per-import limit (also listed in `skipped`). */
  over_limit?: number;
  /** Imported script steps the user must read and confirm. */
  review?: Array<{ rule: string; step: string }>;
  /** Rules whose callback script was left in Lucky (`include_scripts` false). */
  scripts_skipped?: Array<{ rule: string; step: string }>;
  reloaded?: Reloaded;
}
