// Small display pieces shared by several pages.
import { Badge } from "@cloudflare/kumo/components/badge";
import { useApp } from "../app/context";
import { restartedRules } from "../core/config";
import { ago, formatTime } from "../core/format";
import { translateOr } from "../i18n";
import type { Config, EventRecord } from "../core/types";

/** Which running STUN sessions saving `after` restarts; nothing when none. */
export function RestartHint({ after }: { after: Config }) {
  const { config, data, running, lang, t } = useApp();
  const rules = running && config && data ? restartedRules(config, after, data.wan) : [];
  if (rules.length === 0) return null;
  const names = new Intl.ListFormat(lang, { type: "conjunction" }).format(rules.map((r) => r.name || r.id));
  return <span className="text-xs text-kumo-warning">{t("restart.hint", { rules: names })}</span>;
}

export function Ago({ secs, now }: { secs: number; now: number }) {
  const { t } = useApp();
  const [n, unit] = ago(secs, now);
  return <span title={formatTime(secs)}>{t(`ago.${unit}`, { n })}</span>;
}

/** A duration in its largest unit, e.g. "12 分钟". */
export function useDuration() {
  const { t } = useApp();
  return (secs: number) => {
    const [n, unit] = ago(0, Math.max(0, secs));
    return t(`dur.${unit}`, { n });
  };
}

/** Failure class of a step result: `offline`, `auth`, `mismatch`, `setup`. */
export function ClassBadge({ cls }: { cls?: string }) {
  const { lang } = useApp();
  if (!cls) return null;
  return (
    <Badge variant="outline" className="border-kumo-line">
      {translateOr(lang, "class", cls)}
    </Badge>
  );
}

export function ResultBadge({ ok }: { ok: boolean }) {
  const { t } = useApp();
  return <Badge variant={ok ? "success" : "error"}>{ok ? t("result.ok") : t("result.failed")}</Badge>;
}

/** `ok`, `failed`, `skipped` of one step. */
export function StatusBadge({ status }: { status: string }) {
  const { lang } = useApp();
  const variant = status === "ok" ? "success" : status === "failed" ? "error" : "secondary";
  return <Badge variant={variant}>{translateOr(lang, "result", status)}</Badge>;
}

/** `ok`, `warn`, `error` of one doctor check. */
export function LevelBadge({ level }: { level: string }) {
  const { lang } = useApp();
  const variant = level === "ok" ? "success" : level === "warn" ? "warning" : "error";
  return <Badge variant={variant}>{translateOr(lang, "level", level)}</Badge>;
}

export function EventItem({ ev }: { ev: EventRecord }) {
  const { lang, t } = useApp();
  return (
    <li className="grid gap-2 py-3 first:pt-0 last:pb-0">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <ResultBadge ok={ev.ok} />
        <span className="font-medium text-kumo-strong">{translateOr(lang, "event", ev.kind)}</span>
        <span className="text-xs text-kumo-subtle tabular-nums">{formatTime(ev.time)}</span>
      </div>
      <div className="grid gap-0.5 text-xs text-kumo-subtle">
        {ev.addr && (
          <span data-raw-value="true" className="font-mono">
            {ev.old && ev.old !== ev.addr ? `${ev.old} → ${ev.addr}` : ev.addr}
          </span>
        )}
        {ev.notice && (
          <span>
            {t("events.notice")} <span data-raw-value="true">{ev.notice}</span>
          </span>
        )}
      </div>
      {ev.steps.length > 0 && (
        <ul className="grid gap-1.5 border-l border-kumo-line ps-3">
          {ev.steps.map((a, i) => (
            <li key={a.id + i} className="grid gap-0.5">
              <span className="flex flex-wrap items-center gap-2 text-sm">
                <StatusBadge status={a.status} />
                <ClassBadge cls={a.class} />
                <span data-raw-value="true" className="text-kumo-default">{a.name || a.id}</span>
                <span className="text-xs text-kumo-subtle">
                  {/* Events from before 0.4.0 have no stage. */}
                  {a.stage && <>{translateOr(lang, "stage", a.stage)} · </>}
                  {translateOr(lang, "step.type", a.type)}
                  {a.attempts > 0 && <> · {t("events.attempts", { n: a.attempts, ms: a.ms })}</>}
                </span>
              </span>
              {a.message && (
                <span data-raw-value="true" className="text-xs break-all text-kumo-subtle">
                  {a.message}
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}
