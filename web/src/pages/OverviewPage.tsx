import { useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../app/context";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { CopyInline } from "../components/CopyInline";
import { DetailItem, DetailList, SectionCard } from "../components/SectionCard";
import { Ago, EmptyState, useDuration } from "../components/Bits";
import { RunJump, RunLine } from "../components/RunSummary";
import { formatTime, phaseVariant, runSummary, shownAddress } from "../core/format";
import { hasKey, translateOr, type MessageKey } from "../i18n";
import type { RuleStatus, ToggleReply } from "../core/types";

function useAction() {
  const { call, refreshStatus, notify, tError } = useApp();
  const [pending, setPending] = useState<string | null>(null);
  async function run(key: string, target: string, input: unknown, done: string) {
    setPending(key);
    try {
      await call(target, input);
      notify({ title: done, variant: "success" });
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
    } finally {
      setPending(null);
      void refreshStatus();
    }
  }
  return { pending, run };
}

/** A failed part of `enable`/`disable`: it stays until retried or closed. */
interface ToggleFailure {
  next: boolean;
  code: string;
  reply: ToggleReply;
}

function ServiceCard() {
  const { data, lang, enabled, running, status, statusTime, statusLive, call, setEnabled, refreshStatus, notify, t, tError } = useApp();
  const [busy, setBusy] = useState(false);
  const [stopAnchor, setStopAnchor] = useState<HTMLElement | null>(null);
  const [failure, setFailure] = useState<ToggleFailure | null>(null);
  const { pending, run } = useAction();

  async function toggle(next: boolean) {
    setBusy(true);
    try {
      const reply = await call<ToggleReply>(next ? "enable" : "disable");
      setEnabled(reply.enabled, reply.running);
      if (reply.ok === false) {
        // Part of it did not happen: say which, and keep it on screen.
        setFailure({ next, code: reply.code ?? "unknown", reply });
      } else {
        setFailure(null);
        if (next && !reply.running) {
          notify({ title: t("overview.enabledNotRunning"), variant: "warning" });
        } else {
          notify({ title: t(next ? "overview.enabledToast" : "overview.disabledToast"), variant: "success" });
        }
      }
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
    } finally {
      setBusy(false);
      void refreshStatus();
    }
  }

  const fw = status?.fw;
  const persist = status?.persist;
  const failureKey = `toggle.${failure?.code}`;
  return (
    <SectionCard
      title={t("overview.service")}
      description={enabled ? t("overview.service.descOn") : t("overview.service.descOff")}
      action={
        enabled ? (
          <Button variant="secondary" loading={busy} disabled={busy} onClick={(e) => setStopAnchor(e.currentTarget)}>
            {t("overview.disable")}
          </Button>
        ) : (
          <Button variant="primary" loading={busy} disabled={busy} onClick={() => void toggle(true)}>
            {t("overview.enable")}
          </Button>
        )
      }
    >
      {failure && (
        <Banner
          variant="error"
          role="alert"
          size="sm"
          title={t(failure.next ? "toggle.enableFailed" : "toggle.disableFailed")}
          description={
            <span className="grid gap-2">
              <span>{hasKey(failureKey) ? t(failureKey) : t("err.unknown", { code: failure.code })}</span>
              <span className="flex flex-wrap items-center gap-2">
                <Button size="sm" variant="secondary" loading={busy} disabled={busy} onClick={() => void toggle(failure.next)}>
                  {t("common.retry")}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setFailure(null)}>
                  {t("common.close")}
                </Button>
              </span>
            </span>
          }
        />
      )}
      {enabled && running === false && !failure && (
        <Banner variant="error" role="alert" size="sm" title={t("overview.notRunning")} />
      )}
      <DetailList>
        <DetailItem label={t("overview.daemon")}>
          <span className="grid gap-1">
            <span className="flex flex-wrap items-center gap-2">
              <Badge variant={running ? "success" : "secondary"}>
                {running
                  ? status?.phase && status.phase !== "running"
                    ? translateOr(lang, "daemon.phase", status.phase)
                    : t("common.running")
                  : t("common.stopped")}
              </Badge>
              {status && (
                <span className="text-xs text-kumo-subtle">
                  {t("overview.pidSince", { pid: status.pid, time: formatTime(status.started) })}
                </span>
              )}
            </span>
            {statusTime > 0 && (
              <span className="text-xs text-kumo-subtle tabular-nums">
                {t("overview.statusAt", { time: formatTime(Math.floor(statusTime / 1000)) })}
              </span>
            )}
          </span>
        </DetailItem>
        <DetailItem label={t("overview.wan")}>
          <span data-raw-value="true" className="font-mono">
            {status?.wan || data?.wan || t("common.none")}
          </span>
        </DetailItem>
        <DetailItem label={t("overview.clock")}>
          {status ? (
            <Badge variant={status.clock ? "success" : "warning"}>
              {status.clock ? t("overview.clockOk") : t("overview.clockWait")}
            </Badge>
          ) : (
            <span className="text-kumo-subtle">{t("common.unknown")}</span>
          )}
        </DetailItem>
        <DetailItem label={t("overview.persist")}>
          {persist ? (
            <span className="grid gap-1">
              <Badge variant={persist.ok && !persist.degraded ? "success" : "error"}>
                {!persist.ok ? t("overview.persistFailed") : persist.degraded ? t("overview.persistDegraded") : t("overview.persistOk")}
              </Badge>
              {!persist.ok && persist.message && (
                <span data-raw-value="true" lang="zh-CN" className="text-xs text-kumo-subtle">{persist.message}</span>
              )}
              {persist.quarantine_failed && <span className="text-xs text-kumo-danger">{t("overview.persistQuarantine")}</span>}
              {(persist.held ?? 0) > 0 && (
                <span className="text-xs text-kumo-warning">{t("overview.persistHeld", { n: persist.held ?? 0 })}</span>
              )}
              {persist.degraded && (
                <span className="text-xs text-kumo-subtle">
                  {t("overview.persistDegradedDesc")}
                  <span data-raw-value="true" lang="zh-CN">{persist.degraded}</span>
                </span>
              )}
            </span>
          ) : (
            <span className="text-kumo-subtle">{t("common.unknown")}</span>
          )}
        </DetailItem>
        <DetailItem label={t("overview.dnat")}>
          {fw ? (
            <span className="grid gap-1">
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant={fw.ok ? "success" : "error"}>{fw.ok ? t("overview.fwOk") : t("overview.fwBad")}</Badge>
                <span className="text-xs text-kumo-subtle">{t("overview.forwards", { n: fw.forwards })}</span>
              </span>
              {fw.message && (
                <span data-raw-value="true" lang="zh-CN" className="text-xs text-kumo-subtle">
                  {fw.message}
                </span>
              )}
              {(fw.warnings ?? []).length > 0 && (
                <span className="grid gap-0.5 text-xs text-kumo-warning">
                  <span>{t("overview.fwWarnings", { n: fw.warnings?.length ?? 0 })}</span>
                  <ul className="grid gap-0.5">
                    {fw.warnings?.map((w, i) => (
                      <li key={i} data-raw-value="true" lang="zh-CN" className="font-mono break-all">{w}</li>
                    ))}
                  </ul>
                </span>
              )}
            </span>
          ) : (
            <span className="text-kumo-subtle">{t("common.unknown")}</span>
          )}
        </DetailItem>
        <DetailItem label={t("overview.forward")}>
          {fw && fw.forward_dnat !== null ? (
            <Badge variant={fw.forward_dnat ? "success" : "error"}>
              {fw.forward_dnat ? t("overview.forwardOk") : t("overview.forwardBad")}
            </Badge>
          ) : fw ? (
            <span className="grid gap-0.5">
              <span className="text-kumo-subtle">{t("common.unknown")}</span>
              {fw.forward_detail && (
                <span data-raw-value="true" lang="zh-CN" className="text-xs text-kumo-subtle">{fw.forward_detail}</span>
              )}
            </span>
          ) : (
            <span className="text-kumo-subtle">{t("common.unknown")}</span>
          )}
        </DetailItem>
        <DetailItem label={t("overview.fwChecked")}>
          {fw?.checked ? (
            <span className="flex flex-wrap items-center gap-2">
              <span className="tabular-nums">{formatTime(fw.checked)}</span>
              <Button
                size="sm"
                variant="secondary"
                loading={pending === "fw"}
                // Only while the daemon answers: a lost control channel shows an old state.
                disabled={!statusLive || pending !== null}
                onClick={() => void run("fw", "fw_apply", undefined, t("overview.fwApplied"))}
              >
                {t("overview.fwApply")}
              </Button>
            </span>
          ) : (
            <span className="text-kumo-subtle">{t("common.unknown")}</span>
          )}
        </DetailItem>
      </DetailList>
      <ConfirmDialog
        open={stopAnchor !== null}
        anchor={stopAnchor}
        onOpenChange={(open) => {
          if (!open) setStopAnchor(null);
        }}
        title={t("overview.disableConfirm")}
        description={t("overview.disableConfirmDesc")}
        confirmLabel={t("overview.disable")}
        confirmVariant="destructive"
        onConfirm={() => {
          setStopAnchor(null);
          void toggle(false);
        }}
      />
    </SectionCard>
  );
}

/**
 * The rule's forwarding: its mode decides whether there is any, and only a
 * confirmed daemon's read-back proves a target; a failed DNAT result says why
 * it is not active. For TCP also whether the router reached the target and when.
 */
export function TargetLine({ rule }: { rule: RuleStatus }) {
  const { config, lang, statusLive, setTab, t } = useApp();
  const mode = config?.rules.find((r) => r.id === rule.id)?.dnat.mode ?? rule.last_event?.dnat_mode ?? "";
  if (mode === "none") return <span className="text-kumo-subtle">{t("overview.noDnat")}</span>;
  const failed = statusLive ? rule.last_event?.steps.find((s) => s.type === "dnat" && s.status === "failed") : undefined;
  const target = statusLive ? rule.dnat : null;
  const checked = rule.target_checked ?? 0;
  const showCheck = target !== null && !failed && rule.proto === "tcp" && checked > 0 && rule.target_ok !== null;
  const why = failed?.reason ? translateOr(lang, "reason", failed.reason) : "";
  return (
    <span className="grid gap-1">
      {target && <CopyInline value={target} label={t("copy.target", { name: rule.name || rule.id })} />}
      {failed ? (
        <span className="flex flex-wrap items-center gap-2">
          <Badge variant="error">{t("overview.dnatInactive")}</Badge>
          {why && <span className="text-xs text-kumo-danger">{why}</span>}
          <Button size="sm" variant="ghost" onClick={() => setTab("diagnostics")}>
            {t("jump.diagnostics")}
          </Button>
        </span>
      ) : (
        !target && <Badge variant="secondary">{t("overview.dnatUnverified")}</Badge>
      )}
      {showCheck && (
        <span className="flex flex-wrap items-center gap-2">
          <Badge variant={rule.target_ok ? "success" : "warning"}>
            {rule.target_ok ? t("overview.targetOk") : t("overview.targetBad")}
          </Badge>
          <span className="text-xs text-kumo-subtle tabular-nums">{t("overview.checkedAt", { time: formatTime(checked) })}</span>
        </span>
      )}
    </span>
  );
}

/** The current public address in full, else the last one, marked as such. */
export function AddressLine({ rule }: { rule: RuleStatus }) {
  const { t } = useApp();
  const shown = shownAddress(rule);
  if (!shown) return <span className="text-kumo-subtle">—</span>;
  const name = rule.name || rule.id;
  return (
    <span className="grid gap-1">
      <CopyInline value={shown.addr} label={t(shown.current ? "copy.address" : "copy.lastAddress", { name })} />
      {!shown.current && <span className="text-xs text-kumo-warning">{t("overview.lastMappedNote")}</span>}
    </span>
  );
}

function RuleRow({ rule, now }: { rule: RuleStatus; now: number }) {
  const { lang, running, statusLive, openRuleEditor, openRunRecord, t } = useApp();
  const { pending, run } = useAction();
  // Writes wait until the daemon confirmed the status shown.
  const live = running === true && statusLive && rule.enabled;
  const phase = !rule.enabled ? "disabled" : rule.phase || "idle";
  const ev = rule.last_event;
  const duration = useDuration();
  const sum = runSummary({ running }, rule, ev);
  const shown = shownAddress(rule);
  const canResync = live && !rule.busy && shown?.current === true;
  const name = rule.name || rule.id;
  return (
    <li className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="grid min-w-0 gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <span data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">
              {name}
            </span>
            <Badge variant={phaseVariant(rule)}>{translateOr(lang, "phase", phase)}</Badge>
            {rule.phase === "conflict" && rule.conflict && (
              <span className="text-xs text-kumo-subtle">{translateOr(lang, "conflict", rule.conflict)}</span>
            )}
            {rule.busy && <Badge variant="info">{t("overview.busy")}</Badge>}
            {rule.enabled && (rule.down_since ?? 0) > 0 && (
              <Badge variant="warning">
                {t("overview.downFor", { d: duration(now - (rule.down_since ?? 0)) })}
              </Badge>
            )}
          </div>
          <span className="text-xs text-kumo-subtle">
            {t("overview.ruleMeta", { proto: rule.proto.toUpperCase(), port: rule.local_port })}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            loading={pending === "probe"}
            disabled={!live || pending !== null}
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
          <Button size="sm" variant="secondary" onClick={() => openRuleEditor(rule.id)}>
            {t("common.edit")}
          </Button>
        </div>
      </div>
      {rule.enabled && rule.quorum?.warning && (
        <p className="text-xs text-kumo-warning">
          {t("overview.quorum", { need: rule.quorum.need, servers: rule.quorum.servers })}
          <span data-raw-value="true" lang="zh-CN">{rule.quorum.warning}</span>
        </p>
      )}
      {rule.enabled && (
        <dl className="grid gap-x-6 gap-y-3 @lg:grid-cols-2">
          <DetailItem label={shown && !shown.current ? t("overview.lastMapped") : t("overview.mapped")}>
            <AddressLine rule={rule} />
          </DetailItem>
          <DetailItem label={t("overview.since")}>
            {rule.since ? (
              <span className="tabular-nums">
                {formatTime(rule.since)} · <Ago secs={rule.since} now={now} />
              </span>
            ) : (
              <span className="text-kumo-subtle">—</span>
            )}
          </DetailItem>
          <DetailItem label={t("overview.dnatTarget")}>
            <TargetLine rule={rule} />
          </DetailItem>
          <DetailItem label={t("overview.lastEvent")}>
            <span className="grid gap-1.5">
              <RunLine sum={sum} />
              <RunJump sum={sum} />
              {ev && (
                <span className="text-xs text-kumo-subtle">
                  {translateOr(lang, "event", ev.kind)} · <span className="tabular-nums">{formatTime(ev.time)}</span> ·{" "}
                  <Ago secs={ev.time} now={now} />
                </span>
              )}
              <span>
                <Button size="sm" variant="secondary" onClick={() => openRunRecord(rule.id)}>
                  {t("overview.viewRecord")}
                </Button>
              </span>
            </span>
          </DetailItem>
        </dl>
      )}
      {rule.enabled && rule.error && (
        <Banner
          variant="error"
          size="sm"
          title={hasKey(`phase.${rule.phase}Title`) ? t(`phase.${rule.phase}Title` as MessageKey) : undefined}
          description={<span data-raw-value="true" lang="zh-CN">{rule.error}</span>}
        />
      )}
      {rule.enabled && rule.keepalive && (
        <Banner
          variant="alert"
          size="sm"
          title={t("overview.keepaliveFailed")}
          description={<span data-raw-value="true" lang="zh-CN">{rule.keepalive}</span>}
        />
      )}
    </li>
  );
}

/** A rule's status without a daemon: from the config, with no live data. */
export function placeholderStatus(r: { id: string; name: string; enabled: boolean; proto: "tcp" | "udp"; local_port: number }): RuleStatus {
  return {
    id: r.id,
    name: r.name || r.id,
    enabled: r.enabled,
    proto: r.proto,
    local_port: r.local_port,
    phase: "",
    mapped: null,
    current: null,
    last_mapped: null,
    servers: [],
    last_probe: 0,
    error: "",
    keepalive: "",
    busy: false,
    target_ok: null,
    since: 0,
    dnat: null,
    history: [],
    last_event: null,
  };
}

function RulesCard() {
  const { config, status, running, setTab, t } = useApp();
  const now = status?.now ?? Math.floor(Date.now() / 1000);
  // Without a daemon, rules come from the config and have no live data.
  const rules: RuleStatus[] = running && status ? status.rules : (config?.rules ?? []).map(placeholderStatus);
  return (
    <SectionCard
      title={t("overview.rules")}
      description={t("overview.rules.desc")}
      action={
        <Button size="sm" variant="secondary" onClick={() => setTab("rules")}>
          {t("overview.manageRules")}
        </Button>
      }
    >
      {rules.length === 0 ? (
        <EmptyState title={t("rules.empty")} description={t("rules.emptyDesc")} />
      ) : (
        <ul className="grid gap-3">
          {rules.map((r) => (
            <RuleRow key={r.id} rule={r} now={now} />
          ))}
        </ul>
      )}
    </SectionCard>
  );
}

export function OverviewPage() {
  return (
    <div className="grid gap-4">
      <ServiceCard />
      <RulesCard />
    </div>
  );
}
