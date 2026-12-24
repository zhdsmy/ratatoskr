// The details of one rule, opened in place in the rule list: what to do by
// hand, raw errors, the last sync as recorded, and older ones on demand.
// Static: nothing moves, nothing replays, nothing opens or scrolls by itself.
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { Ago, EventItem } from "../../components/Bits";
import { RunJump, RunLine, useRunText } from "../../components/RunSummary";
import { DetailItem, DetailList } from "../../components/SectionCard";
import { eventKey, formatTime, newerEvent, olderEvents, runSummary, SEVERITY_VARIANT, shownAddress } from "../../core/format";
import { translateOr } from "../../i18n";
import type { EventRecord, Rule, RuleStatus } from "../../core/types";
import { useAction } from "../home/useAction";

/** Who an event is, across revisions: its seq, else (old events) its place in the list. */
function identity(ev: EventRecord, i: number): string {
  return ev.seq ? `s${ev.seq}` : `i${i}`;
}

/**
 * Older runs, read only when asked for. The reply also reports its newest
 * run (`onEvents`), so the latest run and the older ones come from one read.
 */
function History({
  ruleId,
  latest,
  watch,
  onEvents,
}: {
  ruleId: string;
  /** The run shown as the latest one. */
  latest: EventRecord | null;
  /** Changes when the rule's events change (`history_rev` and the last event). */
  watch: string;
  onEvents: (events: EventRecord[]) => void;
}) {
  const { lang, tab, call, t, tError } = useApp();
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [events, setEvents] = useState<EventRecord[] | null>(null);
  const eventsRef = useRef<EventRecord[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fresh, setFresh] = useState(0);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const seq = useRef(0);
  const listRef = useRef<HTMLOListElement>(null);
  const anchor = useRef<{ key: string; top: number } | null>(null);
  const [visible, setVisible] = useState(() => document.visibilityState === "visible");

  useEffect(() => {
    const update = () => setVisible(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, []);

  const fetchEvents = useCallback(async () => {
    const mine = ++seq.current;
    setLoading(true);
    setError(null);
    try {
      const reply = await call<{ events: EventRecord[] }>("events", { rule: ruleId });
      if (mine !== seq.current) return;
      const next = reply.events ?? [];
      onEvents(next);
      const prev = eventsRef.current;
      if (prev) {
        const known = new Set(prev.filter((e) => e.seq).map((e) => e.seq));
        setFresh(next.filter((e) => e.seq && !known.has(e.seq)).length);
        // Keep what the reader looks at in place while records are added above it.
        const items = listRef.current?.querySelectorAll<HTMLElement>("[data-event-key]") ?? [];
        for (const el of items) {
          const r = el.getBoundingClientRect();
          if (r.bottom > 0) {
            anchor.current = { key: el.dataset.eventKey ?? "", top: r.top };
            break;
          }
        }
      }
      eventsRef.current = next;
      setEvents(next);
    } catch (err) {
      if (mine === seq.current) setError(tError(err));
    } finally {
      if (mine === seq.current) setLoading(false);
    }
  }, [call, ruleId, tError, onEvents]);

  useLayoutEffect(() => {
    const a = anchor.current;
    anchor.current = null;
    if (!a || !listRef.current) return;
    for (const el of listRef.current.querySelectorAll<HTMLElement>("[data-event-key]")) {
      if (el.dataset.eventKey !== a.key) continue;
      const delta = el.getBoundingClientRect().top - a.top;
      if (delta !== 0) window.scrollBy(0, delta);
      break;
    }
  }, [events]);

  // A new run or a receipt that changed any run: read the list again, but
  // only while it is open and on screen; a hidden page catches up on return.
  const shownKey = useRef(watch);
  const onScreen = open && tab === "overview" && visible;
  useEffect(() => {
    if (!onScreen) return;
    if (shownKey.current === watch && eventsRef.current !== null) return;
    shownKey.current = watch;
    void fetchEvents();
  }, [onScreen, watch, fetchEvents]);

  // The latest run is shown above: list the rest.
  const older = olderEvents(events ?? [], latest);

  return (
    <div className="grid gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="secondary"
          aria-expanded={open}
          aria-controls={listId}
          onClick={() => {
            setOpen((o) => !o);
            setFresh(0);
          }}
        >
          {open ? t("run.hideOlder") : t("run.older")}
        </Button>
        {open && (
          <Button size="sm" variant="ghost" loading={loading} disabled={loading} onClick={() => void fetchEvents()}>
            {t("common.refresh")}
          </Button>
        )}
        <span className="text-xs text-kumo-subtle" aria-live="polite">
          {open && fresh > 0 ? t("run.newRecords", { n: fresh }) : ""}
        </span>
      </div>
      <div id={listId} hidden={!open} className="grid gap-2">
        {error && (
          <Banner
            variant="error"
            role="alert"
            size="sm"
            title={error}
            description={
              <Button size="sm" variant="secondary" onClick={() => void fetchEvents()}>
                {t("common.retry")}
              </Button>
            }
          />
        )}
        {events !== null && older.length === 0 && !error && (
          <p className="text-xs text-kumo-subtle">{t("run.noOlder")}</p>
        )}
        {older.length > 0 && (
          <ol ref={listRef} className="grid gap-2">
            {older.map((ev, i) => {
              const key = identity(ev, i);
              const isOpen = expanded.has(key);
              const sum = runSummary({ running: true }, null, ev);
              return (
                <li key={key} data-event-key={key} className="grid gap-2 rounded-lg border border-kumo-line p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
                      <OlderBadge ev={ev} />
                      <span className="text-kumo-default">{translateOr(lang, "event", ev.kind)}</span>
                      <span className="text-xs text-kumo-subtle tabular-nums">{formatTime(ev.time)}</span>
                    </span>
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-expanded={isOpen}
                      onClick={() =>
                        setExpanded((s) => {
                          const next = new Set(s);
                          if (isOpen) next.delete(key);
                          else next.add(key);
                          return next;
                        })
                      }
                    >
                      {isOpen ? t("common.collapse") : t("run.details")}
                    </Button>
                  </div>
                  {!isOpen && sum.linkage.code === "failed" && <RunLine sum={sum} />}
                  {isOpen && <EventItem ev={ev} />}
                </li>
              );
            })}
          </ol>
        )}
      </div>
    </div>
  );
}

function OlderBadge({ ev }: { ev: EventRecord }) {
  const { badge } = useRunText();
  const b = badge(runSummary({ running: true }, null, ev));
  return <Badge variant={SEVERITY_VARIANT[b.severity]}>{b.text}</Badge>;
}

export function RuleRunPanel({
  id,
  rule,
  live,
}: {
  id: string;
  rule: Rule;
  /** The rule's status; null when the service does not run or does not have the rule yet. */
  live: RuleStatus | null;
}) {
  const { lang, running, status, statusTime, statusLost, statusLive, t } = useApp();
  const { pending, run } = useAction();
  const headingId = useId();
  // The newest run: from the status, or from the history read if that is newer.
  const [head, setHead] = useState<EventRecord | null>(null);
  const onEvents = useCallback((events: EventRecord[]) => setHead(events[0] ?? null), []);
  const ev = newerEvent(live?.last_event ?? null, head);
  const sum = runSummary({ running }, live, ev);
  // Writes wait until the daemon confirmed the status shown.
  const ready = running === true && statusLive && rule.enabled && live !== null;
  const canResync = ready && !live.busy && shownAddress(live)?.current === true;
  const active = rule.enabled ? live : null;
  const raw = (variant: "error" | "alert", title: string, text: string) => (
    <Banner
      variant={variant}
      size="sm"
      title={title}
      description={<span data-raw-value="true" lang="zh-CN">{text}</span>}
    />
  );
  return (
    <section
      id={id}
      aria-labelledby={headingId}
      className="@container/run grid min-w-0 gap-3 border-t border-kumo-line pt-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 id={headingId} tabIndex={-1} className="text-sm font-semibold text-kumo-strong outline-none focus-visible:ring-2 focus-visible:ring-kumo-ring rounded">
          {t("run.title", { name: rule.name || rule.id })}
        </h3>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            loading={pending === "probe"}
            disabled={!ready || pending !== null}
            onClick={() => void run("probe", "probe", { rule: rule.id }, t("overview.probeSent"))}
          >
            {t("overview.probe")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            loading={pending === "resync"}
            disabled={!canResync || pending !== null}
            onClick={() => void run("resync", "resync", { rule: rule.id }, t("overview.resyncSent"))}
          >
            {t("overview.resync")}
          </Button>
        </div>
      </div>
      {active?.error && raw(
        "error",
        active.phase === "conflict" && active.conflict ? translateOr(lang, "conflict", active.conflict) : translateOr(lang, "phase", active.phase),
        active.error,
      )}
      {active?.keepalive && raw("alert", t("run.keepalive"), active.keepalive)}
      {active?.quorum?.warning && raw(
        "alert",
        t("run.quorum", { need: active.quorum.need, servers: active.quorum.servers }),
        active.quorum.warning,
      )}
      <DetailList>
        <DetailItem label={t("rule.localPort")}>
          <span className="tabular-nums">{rule.local_port}</span>
        </DetailItem>
        {active && active.since > 0 && status && (
          <DetailItem label={t("run.since")}>
            <span className="tabular-nums">
              {formatTime(active.since)} · <Ago secs={active.since} now={status.now} />
            </span>
          </DetailItem>
        )}
        {active?.proto === "tcp" && !!active.target_checked && active.target_ok !== null && (
          <DetailItem label={t("run.target")}>
            <span className="tabular-nums">{formatTime(active.target_checked)}</span>
          </DetailItem>
        )}
      </DetailList>
      <div className="grid gap-2">
        <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs text-kumo-subtle">
          <h4 className="font-medium">{t("run.last")}</h4>
          {statusTime > 0 && running && (
            <span className="tabular-nums">
              {t(statusLost ? "run.statusOld" : "overview.statusAt", { time: formatTime(Math.floor(statusTime / 1000)) })}
            </span>
          )}
        </div>
        {live?.busy && <p className="text-xs text-kumo-subtle">{t("run.busy")}</p>}
        {ev ? (
          <>
            <EventItem ev={ev} />
            <RunJump sum={sum} />
          </>
        ) : (
          <p className="text-sm text-kumo-subtle">{running ? t("run.none") : t("run.noLive")}</p>
        )}
      </div>
      <History
        ruleId={rule.id}
        latest={ev}
        watch={`${live?.history_rev ?? 0}:${eventKey(live?.last_event)}`}
        onEvents={onEvents}
      />
    </section>
  );
}
