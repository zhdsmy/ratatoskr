// Small display pieces shared by several pages.
import { Badge } from "@cloudflare/kumo/components/badge";
import { useApp } from "../app/context";
import { channelNames, restartedRules } from "../core/config";
import { ago, formatTime, runSummary, SEVERITY_VARIANT } from "../core/format";
import { hasKey, t, translateOr, type MessageKey } from "../i18n";
import type { Config, EventRecord, NoticeDelivery, StepResult, UiLang } from "../core/types";

/** Which running STUN sessions saving `after` restarts; nothing when none. */
export function RestartHint({ after }: { after: Config }) {
  const { config, data, running, lang, t } = useApp();
  const rules = running && config && data ? restartedRules(config, after, data.auto_wan ?? data.wan) : [];
  if (rules.length === 0) return null;
  const names = new Intl.ListFormat(lang, { type: "conjunction" }).format(rules.map((r) => r.name || r.id));
  return <span className="text-xs text-kumo-warning">{t("restart.hint", { rules: names })}</span>;
}

/** An empty list, drawn like Kumo's small `Empty` without its copy button. */
export function EmptyState({ title, description }: { title: string; description: string }) {
  return (
    <div className="flex w-full flex-col items-center gap-4 rounded-xl border border-kumo-fill bg-kumo-control px-6 py-8 text-kumo-default">
      <div className="flex flex-col items-center gap-2.5">
        <h2 className="text-xl font-semibold text-kumo-default">{title}</h2>
        <p className="max-w-140 text-center text-base leading-normal text-balance text-kumo-subtle">{description}</p>
      </div>
    </div>
  );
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

/**
 * A step result's title, from the event alone: its name, else its localized
 * type. The forwarding step has no name of the user's: the backend names it
 * in Chinese, so its title is the page's own.
 */
export function stepTitle(step: StepResult, lang: UiLang): string {
  if (step.name && step.type !== "dnat") return step.name;
  if (step.type === "dnat") return t(lang, "steptitle.dnat");
  if (step.type === "notify") return t(lang, "steptitle.notify");
  const key = `step.type.${step.type}`;
  return hasKey(key) ? t(lang, key) : t(lang, "steptitle.unknown");
}

/** Stages that only repeat the step type they hold. */
const SAME_STAGE: Record<string, string> = { dnat: "dnat", notify: "notify" };

/** The text of a step's reason code: `reason.<type>.<code>` when that type has its own, else `reason.<code>`. */
export function reasonKey(step: StepResult): MessageKey | null {
  const key = [`reason.${step.type}.${step.reason}`, `reason.${step.reason}`].find(hasKey);
  return step.reason && key ? (key as MessageKey) : null;
}

/** Why a step ended as it did, from its reason code and parameters; the raw message only without a code. */
export function StepReason({ step }: { step: StepResult }) {
  const { config, t: tr } = useApp();
  const target = step.params?.target ?? step.target ?? "";
  const kept = step.reason === "sync_failed";
  const key = reasonKey(step);
  const reason = key ? tr(key) : (step.reason ?? "");
  const sent = step.params?.sent ?? [];
  const failed = step.params?.failed ?? [];
  return (
    <>
      {(reason || target || kept) && (
        <p className="text-xs text-kumo-subtle">
          {reason && <span className={step.status === "failed" ? "text-kumo-danger" : undefined}>{reason}</span>}
          {reason && (target || kept) && " · "}
          {target ? (
            <span>
              {tr(kept ? "events.keptTarget" : "overview.dnatTarget")}{" "}
              <span data-raw-value="true" className="font-mono wrap-anywhere">{target}</span>
            </span>
          ) : kept ? (
            tr("events.noTarget")
          ) : null}
        </p>
      )}
      {sent.length > 0 && (
        <p className="text-xs text-kumo-subtle">
          {tr("events.sentTo")} <span data-raw-value="true">{channelNames(config, sent)}</span>
        </p>
      )}
      {!!step.params?.pending?.length && (
        <p className="text-xs text-kumo-subtle">
          {tr("events.pendingTo")} <span data-raw-value="true">{channelNames(config, step.params.pending)}</span>
        </p>
      )}
      {failed.map((f) => (
        <p key={f.id} className="text-xs break-words text-kumo-danger">
          <span data-raw-value="true">{channelNames(config, [f.id])}</span>
          {tr("punct.colon")}
          <span data-raw-value="true" lang="zh-CN">{f.error}</span>
        </p>
      ))}
      {!step.reason && step.message && (
        <p data-raw-value="true" lang="zh-CN" className="text-xs break-words text-kumo-subtle">
          {step.message}
        </p>
      )}
    </>
  );
}

/** A channel's failure code and detail (ui-rpc.md §8 `Delivery.code`); nothing without a code. */
export function DeliveryCode({ code, detail }: { code?: string; detail?: string }) {
  const { lang } = useApp();
  if (!code && !detail) return null;
  return (
    <>
      {code && <> · {translateOr(lang, "delivery.code", code)}</>}
      {detail && (
        <>
          {" · "}
          <span data-raw-value="true" lang="zh-CN">{detail}</span>
        </>
      )}
    </>
  );
}

function StepLine({ step, title }: { step: StepResult; title: string }) {
  const { lang, t: tr } = useApp();
  const known = step.type === "dnat" || step.type === "notify" || hasKey(`step.type.${step.type}`);
  const showStage = step.stage !== "" && SAME_STAGE[step.stage] !== step.type && hasKey(`stage.${step.stage}`);
  const details: string[] = [];
  if (showStage) details.push(translateOr(lang, "stage", step.stage));
  if (!known) details.push(tr("steptitle.rawType", { type: step.type }));
  if (step.dnat_mode) details.push(translateOr(lang, "dnat.mode", step.dnat_mode));
  return (
    <li className="grid gap-1 py-2 first:pt-0 last:pb-0">
      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
        <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
          <StatusBadge status={step.status} />
          <span data-raw-value="true" className="min-w-0 break-words text-kumo-default">{title}</span>
          <ClassBadge cls={step.class} />
        </span>
        {step.timed === true && (
          <span className="text-xs text-kumo-subtle tabular-nums">
            {tr("events.timed", { n: step.attempts, ms: step.ms })}
          </span>
        )}
      </div>
      {details.length > 0 && <p className="text-xs text-kumo-subtle">{details.join(" · ")}</p>}
      <StepReason step={step} />
    </li>
  );
}

function DeliveryLine({ d }: { d: NoticeDelivery }) {
  const { config, lang, t: tr } = useApp();
  const state = translateOr(lang, "delivery.state", d.state);
  const reason = d.reason ? translateOr(lang, "delivery.reason", d.reason) : "";
  return (
    <li className="grid gap-1">
      <span className="flex flex-wrap items-center gap-2 text-sm">
        <Badge variant={DELIVERY_VARIANT[d.state] ?? "secondary"}>{state}</Badge>
        <span className="text-kumo-default">{translateOr(lang, "delivery.kind", d.kind)}</span>
      </span>
      {(reason || d.merged.length > 0 || d.channels.length > 0) && (
        <ul className="grid gap-0.5 text-xs text-kumo-subtle">
          {reason && <li>{reason}</li>}
          {d.merged.length > 0 && (
            <li>
              {tr("delivery.mergedInto")} <span data-raw-value="true">{channelNames(config, d.merged)}</span>
            </li>
          )}
          {d.channels.map((c) => (
            <li key={c.id}>
              <span data-raw-value="true">{channelNames(config, [c.id])}</span>
              {tr("punct.colon")}
              {translateOr(lang, "delivery.channel", c.state)}
              {c.attempts > 0 && <> · {tr("delivery.attempts", { n: c.attempts })}</>}
              <DeliveryCode code={c.code} detail={c.detail} />
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

const DELIVERY_VARIANT: Record<string, "success" | "warning" | "error" | "info" | "secondary"> = {
  delivered: "success",
  merged: "success",
  partial: "warning",
  failed: "error",
  queued: "info",
  skipped: "secondary",
};

/** The snapshot of the rule an event ran with: protocol, port, DNAT mode, alerts. */
function snapshotText(ev: EventRecord, lang: UiLang): string {
  const parts: string[] = [];
  if (ev.proto) parts.push(ev.proto.toUpperCase());
  if (ev.local_port) parts.push(t(lang, "events.localPort", { port: ev.local_port }));
  if (ev.dnat_mode) parts.push(translateOr(lang, "dnat.mode", ev.dnat_mode));
  if (ev.alerts) {
    const custom = /^custom:(\d+)$/.exec(ev.alerts);
    parts.push(
      custom
        ? t(lang, "events.alertsCustom", { n: Number(custom[1]) })
        : translateOr(lang, "events.alerts", ev.alerts),
    );
  }
  return parts.join(" · ");
}

/**
 * One event as it was recorded. Reads only the event's own fields: never the
 * current config, rule, connections or channels, so editing them does not
 * rewrite history.
 */
export function EventItem({ ev, as: Tag = "div" }: { ev: EventRecord; as?: "div" | "li" }) {
  const { lang, t: tr } = useApp();
  const linkage = runSummary({ running: true }, null, ev).linkage;
  const titles = ev.steps.map((s) => stepTitle(s, lang));
  const count = new Map<string, number>();
  const numbered = titles.map((title) => {
    const n = (count.get(title) ?? 0) + 1;
    count.set(title, n);
    return n;
  });
  const dupes = new Set([...count].filter(([, n]) => n > 1).map(([title]) => title));
  const snapshot = snapshotText(ev, lang);
  const changed = ev.old !== null && ev.old !== ev.addr;
  const deliveries = ev.notice_delivery ?? [];
  // Events from before 0.5.0 have no DNAT record and no delivery receipts.
  const legacyDnat = ev.ok && ev.steps.length > 0 && !ev.dnat_mode && !ev.steps.some((s) => s.type === "dnat");
  return (
    <Tag className="grid min-w-0 gap-2">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <Badge variant={SEVERITY_VARIANT[linkage.severity]}>{tr(`summary.badge.${linkage.code}` as MessageKey)}</Badge>
        <span className="font-medium text-kumo-strong">{translateOr(lang, "event", ev.kind)}</span>
        <span className="text-xs text-kumo-subtle tabular-nums">{formatTime(ev.time)}</span>
      </div>
      {ev.addr && (
        changed ? (
          <dl className="grid gap-1 text-xs @[32rem]/run:hidden">
            <div className="grid gap-0.5">
              <dt className="text-kumo-subtle">{tr("events.oldAddr")}</dt>
              <dd data-raw-value="true" className="font-mono break-all text-kumo-default">{ev.old}</dd>
            </div>
            <div className="grid gap-0.5">
              <dt className="text-kumo-subtle">{tr("events.newAddr")}</dt>
              <dd data-raw-value="true" className="font-mono break-all text-kumo-default">{ev.addr}</dd>
            </div>
          </dl>
        ) : null
      )}
      {ev.addr && (
        <p
          data-raw-value="true"
          className={`text-xs font-mono break-all text-kumo-default ${changed ? "hidden @[32rem]/run:block" : ""}`}
        >
          {changed ? `${ev.old} → ${ev.addr}` : ev.addr}
        </p>
      )}
      {snapshot && <p className="text-xs text-kumo-subtle">{snapshot}</p>}
      {ev.steps.length === 0 ? (
        <p className="text-xs text-kumo-subtle">{tr("events.noSteps")}</p>
      ) : (
        <ol className="grid border-l border-kumo-line ps-3">
          {ev.steps.map((s, i) => (
            <StepLine
              key={`${s.id}:${i}`}
              step={s}
              title={dupes.has(titles[i]) ? tr("events.nth", { title: titles[i], n: numbered[i] }) : titles[i]}
            />
          ))}
        </ol>
      )}
      {legacyDnat && <p className="text-xs text-kumo-subtle">{tr("events.legacyDnat")}</p>}
      {deliveries.length > 0 ? (
        <div className="grid gap-1.5">
          <p className="text-xs font-medium text-kumo-subtle">{tr("rule.alerts")}</p>
          <ul className="grid gap-2">
            {deliveries.map((d, i) => <DeliveryLine key={`${d.kind}:${i}`} d={d} />)}
          </ul>
        </div>
      ) : ev.notice ? (
        <p className="text-xs text-kumo-subtle">
          {tr("events.legacyNotice")}
          {tr("punct.colon")}
          <span data-raw-value="true" lang="zh-CN">{ev.notice}</span>
        </p>
      ) : null}
    </Tag>
  );
}
