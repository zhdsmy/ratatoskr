// The first card of the home page: one sentence on whether the plugin works,
// what needs the user with the next step for each, and the main switch. How
// the service itself is doing folds away below.
import { useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp, useHomeState } from "../../app/context";
import { Advanced } from "../../components/Advanced";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { DetailItem, SectionCard } from "../../components/SectionCard";
import { formatTime, type HeaderState, type Problem } from "../../core/format";
import { hasKey, translateOr, type MessageKey } from "../../i18n";
import type { ToggleReply } from "../../core/types";
import { useAction } from "./useAction";

const DOT: Record<HeaderState, string> = {
  running: "bg-kumo-success",
  disabled: "bg-kumo-line",
  unknown: "bg-kumo-line",
  error: "bg-kumo-danger",
  warning: "bg-kumo-warning",
};

/** A failed part of `enable`/`disable`: it stays until retried or closed. */
interface ToggleFailure {
  next: boolean;
  code: string;
}

export function StatusCard() {
  const { enabled, running, call, setEnabled, refreshStatus, setTab, notify, t, tError } = useApp();
  const home = useHomeState();
  /** The switch on its way: to on, to off, or none. */
  const [busy, setBusy] = useState<boolean | null>(null);
  const [stopAnchor, setStopAnchor] = useState<HTMLElement | null>(null);
  const [failure, setFailure] = useState<ToggleFailure | null>(null);
  // The details open by themselves when the plugin as a whole has a problem.
  // What the user chose holds until those problems change.
  const system = home.problems.filter((p) => p.rule === null).map((p) => p.code).join();
  const [choice, setChoice] = useState<{ system: string; open: boolean } | null>(null);
  const detailsOpen = choice?.system === system ? choice.open : system !== "";

  async function toggle(next: boolean) {
    setBusy(next);
    try {
      const reply = await call<ToggleReply>(next ? "enable" : "disable");
      setEnabled(reply.enabled, reply.running);
      if (reply.ok === false) {
        // Part of it did not happen: say which, and keep it on screen.
        setFailure({ next, code: reply.code ?? "unknown" });
      } else {
        setFailure(null);
        if (next && !reply.running) {
          notify({ title: t("overview.enabledNotRunning"), variant: "warning" });
        } else {
          notify({ title: t(next ? "common.enabled" : "common.disabled"), variant: "success" });
        }
      }
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
    } finally {
      setBusy(null);
      void refreshStatus();
    }
  }

  const desc = `overview.home.${home.code}Desc`;
  const failureKey = `toggle.${failure?.code}`;
  return (
    <SectionCard
      title={
        <span className="flex items-center gap-2">
          <span aria-hidden className={`size-2.5 shrink-0 rounded-full ${DOT[home.header]}`} />
          <span role="status">{t(`overview.home.${home.code}`, { n: home.n })}</span>
        </span>
      }
      description={
        hasKey(desc) ? (
          <span key={home.code} role={home.code === "stopped" ? "alert" : undefined}>{t(desc)}</span>
        ) : undefined
      }
      action={
        <>
          {/* A service that did not stop keeps its way to be stopped. */}
          {(enabled || running) && (
            <Button variant="secondary" loading={busy === false} disabled={busy !== null} onClick={(e) => setStopAnchor(e.currentTarget)}>
              {t("overview.disable")}
            </Button>
          )}
          {!enabled && (
            <Button variant="primary" loading={busy === true} disabled={busy !== null} onClick={() => void toggle(true)}>
              {t("overview.enable")}
            </Button>
          )}
        </>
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
                <Button size="sm" variant="secondary" loading={busy !== null} disabled={busy !== null} onClick={() => void toggle(failure.next)}>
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
      {(home.code === "stopped" || home.code === "lingering") && (
        <div>
          <Button size="sm" variant="secondary" onClick={() => setTab("diagnostics")}>
            {t("jump.diagnostics")}
          </Button>
        </div>
      )}
      {home.problems.length > 0 && (
        <ul className="grid gap-2">
          {home.problems.map((p) => (
            <ProblemItem key={`${p.rule?.id}:${p.code}`} problem={p} />
          ))}
        </ul>
      )}
      <Advanced
        title={t("overview.details")}
        summary={t("overview.detailsHint")}
        open={detailsOpen}
        onOpenChange={(open) => setChoice({ system, open })}
      >
        <ServiceDetails />
      </Advanced>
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

/** One thing to deal with: what it is, what to do next, and a button that goes there. */
function ProblemItem({ problem }: { problem: Problem }) {
  const { openRuleEditor, openRunRecord, setTab, t } = useApp();
  const { code, severity, go, next, rule } = problem;
  const button = (label: string, act: () => void) => (
    <Button size="sm" variant="secondary" onClick={act}>
      {label}
    </Button>
  );
  return (
    <li>
      <Banner
        variant={severity === "error" ? "error" : "alert"}
        size="sm"
        title={(rule ? (rule.name || rule.id) + t("punct.colon") : "") + t(`overview.todo.${code}`, { port: rule?.local_port ?? 0 })}
        description={t(`overview.todo.${next}.next` as MessageKey)}
        action={
          go === null ? undefined
          : rule && go === "record" ? button(t("overview.todo.record"), () => openRunRecord(rule.id))
          : rule && go === "edit" ? button(t("overview.todo.edit"), () => openRuleEditor(rule.id))
          : go !== "record" && go !== "edit" ? button(t(`jump.${go}`), () => setTab(go))
          : undefined
        }
      />
    </li>
  );
}

/** The service, the router's clock and the forwarding rules, item by item. */
function ServiceDetails() {
  const { data, lang, running, status, statusTime, statusLive, t } = useApp();
  const { pending, run } = useAction();
  const { fw, persist } = status ?? {};
  const unknown = <span className="text-kumo-subtle">{t("common.unknown")}</span>;
  return (
    <dl className="grid items-start gap-x-6 gap-y-3 @lg:grid-cols-2">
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
          unknown
        )}
      </DetailItem>
      <DetailItem label={t("overview.persist")}>
        {persist ? (
          <span className="grid gap-1">
            <Badge variant={persist.ok && !persist.degraded ? "success" : "error"}>
              {!persist.ok ? t("overview.persistFailed") : persist.degraded ? t("overview.persistDegraded") : t("level.ok")}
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
          unknown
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
          unknown
        )}
      </DetailItem>
      <DetailItem label={t("overview.forward")}>
        {fw && fw.forward_dnat !== null ? (
          <Badge variant={fw.forward_dnat ? "success" : "error"}>
            {fw.forward_dnat ? t("overview.forwardOk") : t("overview.forwardBad")}
          </Badge>
        ) : (
          <span className="grid gap-0.5">
            {unknown}
            {fw?.forward_detail && (
              <span data-raw-value="true" lang="zh-CN" className="text-xs text-kumo-subtle">{fw.forward_detail}</span>
            )}
          </span>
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
          unknown
        )}
      </DetailItem>
    </dl>
  );
}
