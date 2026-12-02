// Display helpers that do not depend on the language.
import type { RuleStatus, Status } from "./types.ts";

const pad = (n: number) => String(n).padStart(2, "0");

/** Unix seconds as local `YYYY-MM-DD HH:mm:ss`; 0 is empty. */
export function formatTime(secs: number): string {
  if (!secs) return "";
  const d = new Date(secs * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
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

/** One header state from `load.enabled` plus the last `status` reply. */
export function headerState(enabled: boolean | null, running: boolean | null, status: Status | null): HeaderState {
  if (enabled === null || running === null) return "unknown";
  if (!enabled) return running ? "warning" : "disabled";
  if (!running) return "error";
  if (status && statusWarnings(status).length > 0) return "warning";
  return "running";
}

export const HEADER_VARIANT: Record<HeaderState, BadgeVariant> = {
  running: "success",
  disabled: "secondary",
  unknown: "secondary",
  error: "error",
  warning: "warning",
};

/** Problems worth the "warning" header state: firewall, clock, failing rules, unreachable targets. */
export function statusWarnings(status: Status): string[] {
  const out: string[] = [];
  if (!status.fw.ok) out.push("fw");
  if (status.fw.forward_dnat === false) out.push("forward");
  if (!status.clock) out.push("clock");
  for (const r of status.rules) {
    if (!r.enabled) continue;
    if (r.phase === "failing") out.push(`rule:${r.id}`);
    else if (r.target_ok === false) out.push(`target:${r.id}`);
  }
  return out;
}

export function phaseVariant(rule: Pick<RuleStatus, "enabled" | "phase">): BadgeVariant {
  if (!rule.enabled) return "secondary";
  switch (rule.phase) {
    case "mapped":
      return "success";
    case "starting":
      return "info";
    case "failing":
      return "error";
    default:
      return "secondary";
  }
}

/** `ip:port` split for display; anything else is returned as the host. */
export function splitAddr(addr: string): { ip: string; port: string } {
  const i = addr.lastIndexOf(":");
  return i < 0 ? { ip: addr, port: "" } : { ip: addr.slice(0, i), port: addr.slice(i + 1) };
}
