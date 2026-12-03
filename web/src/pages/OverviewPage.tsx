import { useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Empty } from "@cloudflare/kumo/components/empty";
import { useApp } from "../app/context";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { CopyInline } from "../components/CopyInline";
import { DetailItem, DetailList, SectionCard } from "../components/SectionCard";
import { Ago, ResultBadge, useDuration } from "../components/Bits";
import { StepDots } from "../components/FlowDiagram";
import { formatTime, phaseVariant } from "../core/format";
import { translateOr } from "../i18n";
import type { RuleStatus } from "../core/types";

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

function ServiceCard() {
  const { data, enabled, running, status, call, setEnabled, refreshStatus, notify, t, tError } = useApp();
  const [busy, setBusy] = useState(false);
  const [stopAnchor, setStopAnchor] = useState<HTMLElement | null>(null);
  const { pending, run } = useAction();

  async function toggle(next: boolean) {
    setBusy(true);
    try {
      const reply = await call<{ enabled: boolean; running: boolean }>(next ? "enable" : "disable");
      setEnabled(reply.enabled, reply.running);
      notify({ title: t(next ? "overview.enabledToast" : "overview.disabledToast"), variant: "success" });
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
    } finally {
      setBusy(false);
      void refreshStatus();
    }
  }

  const fw = status?.fw;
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
      {enabled && running === false && (
        <Banner variant="error" role="alert" size="sm" title={t("overview.notRunning")} />
      )}
      <DetailList>
        <DetailItem label={t("overview.daemon")}>
          <span className="flex flex-wrap items-center gap-2">
            <Badge variant={running ? "success" : "secondary"}>
              {running ? t("common.running") : t("common.stopped")}
            </Badge>
            {status && (
              <span className="text-xs text-kumo-subtle">
                {t("overview.pidSince", { pid: status.pid, time: formatTime(status.started) })}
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
        <DetailItem label={t("overview.dnat")}>
          {fw ? (
            <span className="grid gap-1">
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant={fw.ok ? "success" : "error"}>{fw.ok ? t("overview.fwOk") : t("overview.fwBad")}</Badge>
                <span className="text-xs text-kumo-subtle">{t("overview.forwards", { n: fw.forwards })}</span>
              </span>
              {fw.message && (
                <span data-raw-value="true" className="text-xs text-kumo-subtle">
                  {fw.message}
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
                disabled={!running || pending !== null}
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

function RuleRow({ rule, now }: { rule: RuleStatus; now: number }) {
  const { lang, running, openRuleEditor, t } = useApp();
  const { pending, run } = useAction();
  const live = running && rule.enabled;
  const phase = !rule.enabled ? "disabled" : rule.phase || "idle";
  const ev = rule.last_event;
  const duration = useDuration();
  return (
    <li className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="grid min-w-0 gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <span data-raw-value="true" className="truncate font-medium text-kumo-strong" title={rule.name}>
              {rule.name}
            </span>
            <Badge variant={phaseVariant(rule)}>{translateOr(lang, "phase", phase)}</Badge>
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
            disabled={!live || pending !== null || !rule.mapped}
            onClick={() => void run("resync", "resync", { rule: rule.id }, t("overview.resyncSent"))}
          >
            {t("overview.resync")}
          </Button>
          <Button size="sm" variant="secondary" onClick={() => openRuleEditor(rule.id)}>
            {t("common.edit")}
          </Button>
        </div>
      </div>
      {rule.enabled && (
        <dl className="grid gap-x-6 gap-y-3 @lg:grid-cols-2">
          <DetailItem label={t("overview.mapped")}>
            {rule.mapped ? <CopyInline value={rule.mapped} /> : <span className="text-kumo-subtle">—</span>}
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
            {rule.dnat ? (
              <span className="flex flex-wrap items-center gap-2">
                <span data-raw-value="true" className="font-mono">{rule.dnat}</span>
                {rule.target_ok !== null && (
                  <Badge variant={rule.target_ok ? "success" : "warning"}>
                    {rule.target_ok ? t("overview.targetOk") : t("overview.targetBad")}
                  </Badge>
                )}
              </span>
            ) : (
              <span className="text-kumo-subtle">{t("overview.noDnat")}</span>
            )}
          </DetailItem>
          <DetailItem label={t("overview.lastEvent")}>
            {ev ? (
              <span className="flex flex-wrap items-center gap-2">
                <ResultBadge ok={ev.ok} />
                <span>{translateOr(lang, "event", ev.kind)}</span>
                <span className="text-xs text-kumo-subtle">
                  <Ago secs={ev.time} now={now} />
                </span>
                <StepDots steps={ev.steps} />
              </span>
            ) : (
              <span className="text-kumo-subtle">{t("overview.noEvent")}</span>
            )}
          </DetailItem>
        </dl>
      )}
      {rule.enabled && rule.error && (
        <Banner variant="error" size="sm" description={<span data-raw-value="true">{rule.error}</span>} />
      )}
      {rule.enabled && rule.keepalive && (
        <Banner
          variant="alert"
          size="sm"
          title={t("overview.keepaliveFailed")}
          description={<span data-raw-value="true">{rule.keepalive}</span>}
        />
      )}
    </li>
  );
}

function RulesCard() {
  const { config, status, running, setTab, t } = useApp();
  const now = status?.now ?? Math.floor(Date.now() / 1000);
  // Without a daemon, rules come from the config and have no live data.
  const rules: RuleStatus[] =
    running && status
      ? status.rules
      : (config?.rules ?? []).map((r) => ({
          id: r.id,
          name: r.name || r.id,
          enabled: r.enabled,
          proto: r.proto,
          local_port: r.local_port,
          phase: "",
          mapped: null,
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
        }));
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
        <Empty size="sm" title={t("rules.empty")} description={t("rules.emptyDesc")} />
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
