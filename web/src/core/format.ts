// Display helpers that do not depend on the language: they return codes the
// pages translate.
import type { EventRecord, Rule, RuleStatus, Status, StepResult } from "./types.ts";

const pad = (n: number) => String(n).padStart(2, "0");

/** Unix seconds as local `YYYY-MM-DD HH:mm:ss`; 0 is empty. */
export function formatTime(secs: number): string {
  if (!secs) return "";
  const d = new Date(secs * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** The browser's offset from UTC, as `UTC+8` or `UTC-3:30`. */
export function timezoneLabel(date: Date = new Date()): string {
  const offset = -date.getTimezoneOffset();
  const sign = offset < 0 ? "-" : "+";
  const abs = Math.abs(offset);
  const minutes = abs % 60;
  return `UTC${sign}${Math.floor(abs / 60)}${minutes ? `:${pad(minutes)}` : ""}`;
}

/** Elapsed time split into the largest unit: `[value, unit]`. */
export function ago(secs: number, now: number): [number, "s" | "m" | "h" | "d"] {
  const d = Math.max(0, now - secs);
  if (d < 60) return [d, "s"];
  if (d < 3600) return [Math.floor(d / 60), "m"];
  if (d < 86400) return [Math.floor(d / 3600), "h"];
  return [Math.floor(d / 86400), "d"];
}

export type HeaderState = "running" | "disabled" | "unknown" | "error" | "warning";
export type BadgeVariant = "success" | "warning" | "error" | "info" | "secondary";

export const HEADER_VARIANT: Record<HeaderState, BadgeVariant> = {
  running: "success",
  disabled: "secondary",
  unknown: "secondary",
  error: "error",
  warning: "warning",
};

/** `ip:port` split for display; anything else is returned as the host. */
export function splitAddr(addr: string): { ip: string; port: string } {
  const i = addr.lastIndexOf(":");
  return i < 0 ? { ip: addr, port: "" } : { ip: addr.slice(0, i), port: addr.slice(i + 1) };
}

// ---- status snapshots ------------------------------------------------------

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** Is `value` a `Status` the page can render? Anything else is ignored. */
export function isStatus(value: unknown): value is Status {
  if (!isObj(value)) return false;
  if (typeof value.now !== "number" || typeof value.started !== "number") return false;
  if (!isObj(value.fw) || typeof value.fw.ok !== "boolean") return false;
  if (!Array.isArray(value.rules)) return false;
  return value.rules.every((r) => isObj(r) && typeof r.id === "string" && typeof r.phase === "string" && Array.isArray(r.history));
}

/**
 * Should `next` replace the snapshot shown? Only snapshots of the daemon
 * start the `status` call confirmed (`boot`, null before any confirmation)
 * count; within it `snapshot_seq` orders them. Wall-clock times never order
 * two starts: a restart in the same second or after the clock went back
 * would otherwise lose to the old one.
 */
export function newerSnapshot(prev: Status | null, next: Status, boot: string | null): boolean {
  const id = next.boot_id ?? "";
  if (boot === null || id !== boot) return false;
  if (!prev || (prev.boot_id ?? "") !== id || !id) return true;
  return (next.snapshot_seq ?? 0) > (prev.snapshot_seq ?? 0);
}

/**
 * Orders config loads against writes. Each load and each write (`save`,
 * `plex_link`, `import_lucky`) takes the next number. Only the newest load
 * counts: a later load or write makes it stale, so its reply (or failure)
 * is dropped and can neither be shown nor lift the write lock.
 */
export function loadGate() {
  let seq = 0;
  return {
    begin: () => ++seq,
    write: () => {
      seq += 1;
    },
    current: (n: number) => n === seq,
  };
}

/**
 * The newer of the rule's last event from the status and the head of an
 * `events` reply: by `seq`, then `rev`. Without seqs the status wins.
 */
export function newerEvent(a: EventRecord | null, b: EventRecord | null): EventRecord | null {
  if (!a || !b) return a ?? b;
  if (!a.seq || !b.seq) return a;
  return b.seq > a.seq || (b.seq === a.seq && (b.rev ?? 0) > (a.rev ?? 0)) ? b : a;
}

/** The runs of an `events` reply other than `latest`: the same seq is the same run, wherever it is. */
export function olderEvents(events: EventRecord[], latest: EventRecord | null): EventRecord[] {
  if (!latest) return events;
  if (latest.seq) return events.filter((e) => e.seq !== latest.seq);
  // Old events without seq: only the head can be the latest one.
  const same = (e: EventRecord) => e.time === latest.time && e.kind === latest.kind && e.finished === latest.finished;
  return events.filter((e, i) => !(i === 0 && same(e)));
}

/** `(seq, rev)` of an event, to tell an update apart. */
export function eventKey(ev: EventRecord | null | undefined): string {
  if (!ev) return "";
  return `${ev.seq ?? 0}:${ev.rev ?? 0}:${ev.time}:${ev.finished}`;
}

// ---- run summary -----------------------------------------------------------

/** How a part of a rule's run reads: worst first. */
export type Severity = "error" | "warn" | "busy" | "ok" | "neutral";
const RANK: Record<Severity, number> = { error: 4, warn: 3, busy: 2, ok: 1, neutral: 0 };

export const SEVERITY_VARIANT: Record<Severity, BadgeVariant> = {
  error: "error",
  warn: "warning",
  busy: "info",
  ok: "success",
  neutral: "secondary",
};

export interface SummaryPart {
  /** Translated as `summary.<part>.<code>`. */
  code: string;
  severity: Severity;
  /** `linkage` failed: its first failed step and how many more failed. */
  first?: StepResult;
  more?: number;
  /** `notice`: channels that failed and in total (steps and system notices). */
  failed?: number;
  total?: number;
  /** `linkage` failed after a publish step succeeded. */
  published?: boolean;
  /** `notice`: each kind of outcome there is, beside the badge's code, so a mixed result shows all of them. */
  counts?: NoticeCounts;
}

/** Notifications of a run by outcome: delivered, failed (in part too), still sending, waiting for review. */
export interface NoticeCounts {
  delivered: number;
  failed: number;
  queued: number;
  review: number;
}

export interface RunSummary {
  mapping: SummaryPart;
  linkage: SummaryPart;
  /** Null when the run sent no notification. */
  notice: SummaryPart | null;
  /** The worst part; `neutral` when the rule is not active. */
  severity: Severity;
  /** The service runs and the rule is enabled: problems are current. */
  active: boolean;
}

const worst = (parts: Array<SummaryPart | null>): Severity =>
  parts.reduce<Severity>((acc, p) => (p && RANK[p.severity] > RANK[acc] ? p.severity : acc), "neutral");

function mappingPart(running: boolean | null, rule: RuleStatus | null): SummaryPart {
  if (running === null) return { code: "unknown", severity: "neutral" };
  if (!running) return { code: "offline", severity: "neutral" };
  if (!rule) return { code: "none", severity: "neutral" };
  if (!rule.enabled) return { code: "disabled", severity: "neutral" };
  switch (rule.phase) {
    case "mapped":
      return { code: "mapped", severity: "ok" };
    case "starting":
      return { code: "starting", severity: "busy" };
    case "failing":
      return { code: rule.down_since ? "down" : "failing", severity: "error" };
    case "conflict":
      return { code: "conflict", severity: "error" };
    case "error":
      return { code: "error", severity: "error" };
    default:
      return { code: "none", severity: "neutral" };
  }
}

/** Skip reasons that mean nothing went wrong. */
const BENIGN_SKIPS = new Set(["not_required", "prior_failed", "sync_failed"]);

function linkagePart(rule: RuleStatus | null, ev: EventRecord | null): SummaryPart {
  const part = linkageOf(rule, ev);
  // A failed run may already have published the new address.
  if (part.severity === "error" && ev?.steps.some((s) => s.stage === "publish" && s.status === "ok")) part.published = true;
  return part;
}

function linkageOf(rule: RuleStatus | null, ev: EventRecord | null): SummaryPart {
  if (rule?.busy) return { code: "running", severity: "busy" };
  if (rule?.trigger === "blocked:persist") return { code: "blocked", severity: "warn" };
  if (!ev) return { code: "none", severity: "neutral" };
  const work = ev.steps.filter((s) => s.type !== "notify");
  const failed = work.filter((s) => s.status === "failed");
  // The run was for an address the session no longer holds: a newer run is due.
  const current = rule?.current ?? null;
  const stale = current !== null && ev.addr !== null && ev.addr !== current;
  if (failed.length > 0) {
    return { code: stale ? "staleFailed" : "failed", severity: stale ? "neutral" : "error", first: failed[0], more: failed.length - 1 };
  }
  if (!ev.ok) return { code: stale ? "staleFailed" : "failed", severity: stale ? "neutral" : "error" };
  if (work.some((s) => s.status === "skipped" && s.reason === "review")) return { code: "review", severity: "warn" };
  if (work.some((s) => s.status === "skipped" && !BENIGN_SKIPS.has(s.reason ?? ""))) {
    return { code: "skipped", severity: "warn" };
  }
  if (ev.steps.length === 0) return { code: "legacy", severity: "neutral" };
  return { code: stale ? "staleOk" : "ok", severity: stale ? "neutral" : "ok" };
}

function noticePart(ev: EventRecord | null): SummaryPart | null {
  if (!ev) return null;
  let ok = 0;
  let failed = 0;
  let partial = 0;
  let queued = 0;
  let skipped = 0;
  let review = 0;
  const accepted = new Set<string>();
  for (const s of ev.steps) {
    if (s.type !== "notify") continue;
    const { sent = [], failed: errors = [], pending = [] } = s.params ?? {};
    if (sent.length + errors.length + pending.length) {
      sent.forEach((id) => accepted.add(id));
      ok += sent.length;
      failed += errors.length;
      queued += pending.length || Number(s.status === "pending");
      continue;
    }
    if (s.status === "ok") ok += 1;
    else if (s.status === "failed") failed += 1;
    // Recorded before sending; the receipts finish it.
    else if (s.status === "pending") queued += 1;
    else if (s.reason === "review") review += 1;
  }
  for (const d of ev.notice_delivery ?? []) {
    for (const id of d.merged ?? []) {
      if (!accepted.has(id)) ok++;
      accepted.add(id);
    }
    if (d.channels?.length) {
      for (const ch of d.channels) {
        if (ch.state === "delivered") ok++;
        else if (ch.state === "failed") failed++;
        else if (ch.state === "pending") queued++;
      }
      continue;
    }
    if (d.state === "merged" && d.merged?.length) continue;
    if (d.state === "delivered" || d.state === "merged") ok += 1;
    else if (d.state === "failed") failed += 1;
    else if (d.state === "partial") partial += 1;
    else if (d.state === "queued") queued += 1;
    else if (d.state === "skipped") skipped += 1;
  }
  const total = ok + failed + partial + queued;
  const counts = { delivered: ok, failed: failed + partial, queued, review };
  const part = (code: string, severity: Severity, more?: Partial<SummaryPart>): SummaryPart => ({ code, severity, ...more, counts });
  // A failure stays visible while other channels are still sending.
  if (failed > 0 && ok + partial + queued === 0) return part("failed", "error", { failed, total });
  if (failed > 0 || partial > 0) return part("partial", "warn", { failed: failed + partial, total });
  if (queued > 0) return part("queued", "busy", { failed, total });
  if (review > 0) return part("review", "warn");
  if (ok > 0) return part("delivered", "ok", { failed: 0, total });
  if (skipped > 0) return part("skipped", "neutral");
  // Events from before 0.5.0 only have a summary that proves no delivery.
  if (ev.notice) return part("legacy", "neutral");
  return null;
}

/**
 * What a rule's mapping, newest run and its notifications look like, from the
 * service state, the rule's status and its newest event only. The overview,
 * the rule list and the run record all read it.
 */
export function runSummary(
  service: { running: boolean | null },
  rule: RuleStatus | null,
  ev: EventRecord | null,
): RunSummary {
  const mapping = mappingPart(service.running, rule);
  const linkage = linkagePart(rule, ev);
  const notice = noticePart(ev);
  const active = service.running === true && rule !== null && rule.enabled;
  return { mapping, linkage, notice, severity: active ? worst([mapping, linkage, notice]) : "neutral", active };
}

// ---- the home page's conclusion --------------------------------------------

type Go = "record" | "edit" | "diagnostics" | "apps" | "channels" | null;

/**
 * What can need the user, with how bad it is and where to act on it: the
 * rule's details (`record`) or editor (`edit`), or another page. The page
 * says each as `overview.todo.<code>` and what to do in `….next`, which
 * several can share: the plugin tries again by itself (`retry`), or the
 * devices are out of reach (`cut`).
 */
export const PROBLEMS = {
  // The plugin as a whole.
  fw: ["error", "diagnostics"],
  fwWarnings: ["warn", "diagnostics"],
  forward: ["error", "diagnostics", "cut"],
  clock: ["warn", null],
  persist: ["error", null],
  quarantine: ["error", null],
  degraded: ["warn", null],
  // One rule: its public address, then its last sync.
  failing: ["error", "diagnostics", "retry"],
  down: ["error", "diagnostics", "retry"],
  conflict: ["error", "edit"],
  conflictSelf: ["error", "record"],
  error: ["error", "record", "retry"],
  target: ["warn", "edit"],
  keepalive: ["warn", "record"],
  quorum: ["warn", "edit"],
  dnat: ["error", "diagnostics", "cut"],
  auth: ["error", "apps"],
  sync: ["error", "record", "retry"],
  paused: ["warn", null],
  review: ["warn", "edit"],
  skipped: ["warn", "record"],
  notice: ["warn", "channels"],
} as const satisfies Record<string, readonly ["error" | "warn", Go, ("retry" | "cut")?]>;
export type ProblemCode = keyof typeof PROBLEMS;

export interface Problem {
  code: ProblemCode;
  severity: "error" | "warn";
  go: Go;
  /** Which `overview.todo.<next>.next` says what to do. */
  next: string;
  /** The rule it is about; null for the plugin as a whole. */
  rule: Rule | null;
}

/** The home page's first line (`overview.home.<code>`) and the header state it stands for. */
export const HOME = {
  reading: "running",
  disabled: "disabled",
  lingering: "warning",
  stopped: "error",
  lost: "warning",
  starting: "running",
  stopping: "running",
  attention: "warning",
  empty: "running",
  idle: "running",
  connecting: "running",
  ok: "running",
} as const satisfies Record<string, HeaderState>;
export type HomeCode = keyof typeof HOME;

export interface HomeState {
  code: HomeCode;
  header: HeaderState;
  /** Problems to act on, rules waiting for an address, or rules running, as the code says. */
  n: number;
  problems: Problem[];
}

/** What needs the user in a confirmed status, for the rules enabled in `rules`; errors first. */
function problemsOf(status: Status, rules: Rule[]): Problem[] {
  const out: Problem[] = [];
  const add = (code: ProblemCode, rule: Rule | null = null) => {
    const [severity, go, next = code]: readonly ["error" | "warn", Go, string?] = PROBLEMS[code];
    out.push({ code, severity, go, next, rule });
  };
  const { fw, persist } = status;
  if (!fw.ok) add("fw");
  if (fw.warnings?.length) add("fwWarnings");
  if (fw.forward_dnat === false) add("forward");
  if (!status.clock) add("clock");
  if (persist?.quarantine_failed) add("quarantine");
  else if (persist && !persist.ok) add("persist");
  else if (persist?.degraded) add("degraded");
  for (const rule of rules) {
    const live = status.rules.find((r) => r.id === rule.id);
    // Waiting steps are known without a run; the rest needs a session.
    const waiting = rule.steps.some((s) => s.review);
    if (!live?.enabled) {
      if (waiting) add("review", rule);
      continue;
    }
    const { mapping, linkage, notice } = runSummary({ running: true }, live, live.last_event);
    if (mapping.code === "conflict") add(live.conflict === "self" ? "conflictSelf" : "conflict", rule);
    else if (mapping.code === "failing" || mapping.code === "down" || mapping.code === "error") add(mapping.code, rule);
    else {
      // Without an address these two follow from its absence.
      if (live.target_ok === false) add("target", rule);
      if (live.keepalive) add("keepalive", rule);
    }
    if (live.quorum?.warning) add("quorum", rule);
    if (linkage.code === "failed") {
      const { type, class: cls } = linkage.first ?? {};
      add(type === "dnat" ? "dnat" : type === "app" && cls === "auth" ? "auth" : "sync", rule);
    }
    // A failed save already says that syncing is paused.
    if (linkage.code === "blocked" && persist?.ok !== false) add("paused", rule);
    if (waiting || linkage.code === "review" || notice?.code === "review") add("review", rule);
    else if (linkage.code === "skipped") add("skipped", rule);
    if (notice?.code === "failed" || notice?.code === "partial") add("notice", rule);
  }
  return out.sort((a, b) => RANK[b.severity] - RANK[a.severity]);
}

/**
 * The one sentence the home page and the header start from: whether the
 * plugin works and, when not, how many things need the user. `rules` is the
 * saved config: a disabled rule never counts. Only a status the daemon
 * confirmed (`live`) says anything about rules; `lost` means the last
 * attempt to read it failed.
 */
export function homeState(
  service: { enabled: boolean | null; running: boolean | null; live: boolean; lost: boolean },
  status: Status | null,
  rules: Rule[],
): HomeState {
  const state = (code: HomeCode, n = 0, problems: Problem[] = []): HomeState => ({ code, header: HOME[code], n, problems });
  const { enabled, running, live, lost } = service;
  if (enabled === null || running === null) return { ...state("reading"), header: "unknown" };
  if (!enabled) return state(running ? "lingering" : "disabled");
  if (!running) return state("stopped");
  if (lost) return state("lost");
  if (!live || !status) return state("reading");
  if (status.phase === "starting" || status.phase === "stopping") return state(status.phase);
  const on = rules.filter((r) => r.enabled);
  const problems = problemsOf(status, on);
  if (problems.length > 0) return state("attention", problems.length, problems);
  if (on.length === 0) return state(rules.length === 0 ? "empty" : "idle");
  const mapped = on.filter((r) => status.rules.some((s) => s.id === r.id && s.enabled && s.phase === "mapped"));
  if (mapped.length < on.length) return state("connecting", on.length - mapped.length);
  return state("ok", on.length);
}

/** The address a rule shows: the current mapping, else the last one saved (stale). */
export function shownAddress(rule: RuleStatus | null): { addr: string; current: boolean } | null {
  if (!rule) return null;
  const current = rule.current !== undefined ? rule.current : rule.phase === "mapped" ? rule.mapped : null;
  if (current) return { addr: current, current: true };
  const last = rule.last_mapped ?? rule.mapped ?? rule.history[0]?.addr ?? null;
  return last ? { addr: last, current: false } : null;
}
