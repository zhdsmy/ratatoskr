// Editor for one rule: fields, flow, events. Saving submits the whole
// config with this rule replaced (ui-rpc.md `save`).
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ArrowDownIcon } from "@phosphor-icons/react/dist/csr/ArrowDown";
import { ArrowLeftIcon } from "@phosphor-icons/react/dist/csr/ArrowLeft";
import { ArrowUpIcon } from "@phosphor-icons/react/dist/csr/ArrowUp";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Popover } from "@cloudflare/kumo/components/popover";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp } from "../../app/context";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { EventItem, RestartHint, StatusBadge } from "../../components/Bits";
import { CHECKBOX_RING } from "../../components/checkbox";
import { FlowDiagram, stepLabel } from "../../components/FlowDiagram";
import {
  Field,
  IssueList,
  ListField,
  NumberField,
  SelectField,
  SwitchRow,
  TextField,
  useIssueTexts,
} from "../../components/Fields";
import { SectionCard } from "../../components/SectionCard";
import {
  appStage,
  channelNames,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  moveStep,
  newStep,
  slugify,
  stepSecrets,
  uniqueId,
} from "../../core/config";
import { translateOr } from "../../i18n";
import {
  STAGES,
  type AlertMode,
  type Alerts,
  type DnatMode,
  type EventRecord,
  type Issue,
  type Proto,
  type Rule,
  type Step,
  type StepResult,
} from "../../core/types";
import { STEP_FIELDS, StepEditor } from "./StepEditor";

const RULE_FIELDS =
  /^(id|name|note|local_port|interface|stun_servers(\.\d+)?|keepalive_hosts(\.\d+)?|keepalive_interval|probe_interval|timeout|retry_interval|dnat\.(mode|host|port)|alerts\.(mode|channels(\.\d+)?))$/;
const ADVANCED_FIELDS = /^(id|keepalive_interval|probe_interval|timeout|retry_interval)$/;

/** Does the rule editor show this issue (path relative to `rules.<i>`)? */
export function ruleClaims(rest: string): boolean {
  if (RULE_FIELDS.test(rest)) return true;
  const m = /^steps\.\d+\.(.+)$/.exec(rest);
  return m !== null && STEP_FIELDS.test(m[1]);
}

type Confirm = { kind: "saveTest"; stepId: string; anchor: HTMLElement } | null;
type Test = { running: boolean; result?: StepResult; error?: string };

export function RuleEditor({ initial, onClose }: { initial: Rule; onClose: () => void }) {
  const { config, status, savedSecrets, saveConfig, call, notify, t, tError } = useApp();
  const [draft, setDraft] = useState<Rule>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [open, setOpen] = useState<Set<string>>(() => new Set());
  const [customServers, setCustomServers] = useState(initial.stun_servers.length > 0);
  const [customHosts, setCustomHosts] = useState(initial.keepalive_hosts.length > 0);
  const [advanced, setAdvanced] = useState(false);
  const [tests, setTests] = useState<Record<string, Test>>({});
  const [confirm, setConfirm] = useState<Confirm>(null);
  const [resyncId, setResyncId] = useState<string | null>(null);
  const flowRef = useRef<HTMLDivElement>(null);

  // The saved copy of this rule, matched by its loaded ID.
  const savedIndex = config?.rules.findIndex((r) => draft.$orig !== undefined && r.id === draft.$orig) ?? -1;
  const saved = savedIndex >= 0 ? config!.rules[savedIndex] : null;
  const index = savedIndex >= 0 ? savedIndex : (config?.rules.length ?? 0);
  const dirty = saved === null || differs(draft, saved) || clear.size > 0;
  const live = saved ? (status?.rules.find((r) => r.id === saved.id) ?? null) : null;

  // After a save, continue with the reloaded copy (fresh `$orig` and secret list).
  useEffect(() => {
    if (!resyncId || !config) return;
    const fresh = config.rules.find((r) => r.id === resyncId);
    if (fresh) {
      setDraft(fresh);
      setIdTouched(true);
      setClear(new Set());
      setIssues([]);
    }
    setResyncId(null);
  }, [config, resyncId]);

  const map = useMemo(() => issuesUnder(issues, `rules.${index}`), [issues, index]);
  const otherIssues = issues.filter((i) => {
    const head = `rules.${index}.`;
    return !(i.path.startsWith(head) && ruleClaims(i.path.slice(head.length)));
  });
  const err = (field: string) => fieldIssues(map, field);

  const set = (patch: Partial<Rule>) => setDraft((d) => ({ ...d, ...patch }));
  const setStep = (i: number, a: Step) => setDraft((d) => ({ ...d, steps: d.steps.map((x, j) => (j === i ? a : x)) }));
  const toggle = (key: string, on: boolean) =>
    setOpen((o) => {
      const next = new Set(o);
      if (on) next.add(key);
      else next.delete(key);
      return next;
    });
  // A node of the diagram opens its step and brings it into view.
  const openStep = (key: string) => {
    toggle(key, true);
    requestAnimationFrame(() =>
      flowRef.current?.querySelector(`[data-step="${CSS.escape(key)}"]`)?.scrollIntoView({ block: "nearest" }),
    );
  };
  const addClear = (path: string) => setClear((c) => new Set([...c, path]));
  const undoClear = (path: string) =>
    setClear((c) => {
      const next = new Set(c);
      next.delete(path);
      return next;
    });

  async function save(): Promise<boolean> {
    if (!config) return false;
    setSaving(true);
    try {
      const rules = [...config.rules];
      if (savedIndex >= 0) rules[savedIndex] = draft;
      else rules.push(draft);
      const out = await saveConfig({ ...config, rules }, clearList(clear, savedSecrets));
      if (!out) return false;
      if (!out.saved) {
        setIssues(out.issues);
        // Open every step that has an issue.
        const bad = new Set(open);
        for (const i of out.issues) {
          const m = new RegExp(`^rules\\.${index}\\.steps\\.(\\d+)\\.`).exec(i.path);
          const a = m ? draft.steps[Number(m[1])] : undefined;
          if (a?.$key) bad.add(a.$key);
        }
        setOpen(bad);
        notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
        return false;
      }
      setResyncId(draft.id);
      return true;
    } finally {
      setSaving(false);
    }
  }

  async function runTest(stepId: string, timeout: number) {
    setTests((s) => ({ ...s, [stepId]: { running: true } }));
    try {
      const result = await call<StepResult>("test_step", { rule: draft.id, step: stepId }, {
        async: true,
        timeoutMs: (timeout + 60) * 1000,
      });
      setTests((s) => ({ ...s, [stepId]: { running: false, result } }));
    } catch (e) {
      setTests((s) => ({ ...s, [stepId]: { running: false, error: tError(e) } }));
    }
  }

  const nameErr = useIssueTexts(err("name"));
  const idErr = useIssueTexts(err("id"));
  const portErr = useIssueTexts(err("local_port"));
  const ifErr = useIssueTexts(err("interface"));
  const srvErr = useIssueTexts(err("stun_servers"));
  const hostsErr = useIssueTexts(err("keepalive_hosts"));
  const kaErr = useIssueTexts(err("keepalive_interval"));
  const probeErr = useIssueTexts(err("probe_interval"));
  const toErr = useIssueTexts(err("timeout"));
  const retryErr = useIssueTexts(err("retry_interval"));
  const noteErr = useIssueTexts(err("note"));
  const dModeErr = useIssueTexts(err("dnat.mode"));
  const dHostErr = useIssueTexts(err("dnat.host"));
  const dPortErr = useIssueTexts(err("dnat.port"));

  const general = config?.general;
  // Issues inside the folded section open it.
  const advancedOpen = advanced || [...map.keys()].some((k) => ADVANCED_FIELDS.test(k));
  const takenIds = (config?.rules ?? []).filter((_, i) => i !== savedIndex).map((r) => r.id);

  return (
    <div className="grid gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={onClose}>
            <ArrowLeftIcon size={14} aria-hidden />
            {t("rules.back")}
          </Button>
          <h2 className="text-base font-semibold text-kumo-strong">
            {saved ? t("rules.editTitle", { name: saved.name || saved.id }) : t("rules.newTitle")}
          </h2>
          {dirty && <Badge variant="warning">{t("common.unsaved")}</Badge>}
        </div>
      </div>

      <SectionCard title={t("rule.basic")}>
        <div className="grid gap-4 @md:grid-cols-2">
          <TextField
            label={t("rule.name")}
            value={draft.name}
            errors={nameErr}
            placeholder="qBittorrent"
            description={t("field.nameDesc")}
            onChange={(name) =>
              set(idTouched ? { name } : { name, id: uniqueId(slugify(name), takenIds, "rule") })
            }
          />
          <SelectField<Proto>
            label={t("rule.proto")}
            value={draft.proto}
            items={{ tcp: "TCP", udp: "UDP" }}
            onChange={(proto) => set({ proto })}
          />
          <NumberField
            label={t("rule.localPort")}
            value={draft.local_port}
            errors={portErr}
            description={t("rule.localPortDesc")}
            onChange={(local_port) => set({ local_port: Math.min(local_port, 65535) })}
          />
          <TextField
            label={t("rule.interface")}
            value={draft.interface}
            errors={ifErr}
            mono
            placeholder={t("rule.interfacePlaceholder")}
            description={t("rule.interfaceDesc")}
            onChange={(v) => set({ interface: v.trim() })}
          />
          <TextField
            label={t("rule.note")}
            className="@md:col-span-2"
            value={draft.note}
            errors={noteErr}
            placeholder={t("rule.notePlaceholder")}
            description={t("rule.noteDesc", { n: [...draft.note].length })}
            onChange={(note) => set({ note: note.replace(/[\u0000-\u001f\u007f]/g, "") })}
          />
        </div>
        <SwitchRow
          label={t("rule.enabled")}
          description={t("rule.enabledDesc")}
          checked={draft.enabled}
          onChange={(enabled) => set({ enabled })}
        />
      </SectionCard>

      <SectionCard title={t("rule.stun")} description={t("rule.stunDesc")}>
        <div className="grid gap-4">
          <SelectField<"inherit" | "custom">
            label={t("rule.servers")}
            className="@md:w-72"
            value={customServers ? "custom" : "inherit"}
            items={{ inherit: t("rule.inherit", { n: general?.stun_servers.length ?? 0 }), custom: t("rule.custom") }}
            errors={customServers ? undefined : srvErr}
            onChange={(v) => {
              setCustomServers(v === "custom");
              set({ stun_servers: v === "custom" ? [...(general?.stun_servers ?? [])] : [] });
            }}
          />
          {customServers && (
            <ListField
              label={t("rule.serversList")}
              value={draft.stun_servers}
              errors={srvErr}
              rows={5}
              description={t("field.serversDesc")}
              onChange={(stun_servers) => set({ stun_servers })}
            />
          )}
          {draft.proto === "tcp" && (
            <>
              <SelectField<"inherit" | "custom">
                label={t("rule.keepaliveHosts")}
                className="@md:w-72"
                value={customHosts ? "custom" : "inherit"}
                items={{
                  inherit: t("rule.inherit", { n: general?.keepalive_hosts.length ?? 0 }),
                  custom: t("rule.custom"),
                }}
                errors={customHosts ? undefined : hostsErr}
                onChange={(v) => {
                  setCustomHosts(v === "custom");
                  set({ keepalive_hosts: v === "custom" ? [...(general?.keepalive_hosts ?? [])] : [] });
                }}
              />
              {customHosts && (
                <ListField
                  label={t("rule.keepaliveList")}
                  value={draft.keepalive_hosts}
                  errors={hostsErr}
                  rows={3}
                  description={t("field.keepaliveDesc")}
                  onChange={(keepalive_hosts) => set({ keepalive_hosts })}
                />
              )}
            </>
          )}
        </div>
      </SectionCard>

      <SectionCard title={t("rule.dnat")} description={t("rule.dnatDesc")}>
        <div className="grid gap-4 @lg:grid-cols-[minmax(0,14rem)_minmax(0,1fr)_minmax(0,8rem)]">
          <SelectField<DnatMode>
            label={t("rule.dnatMode")}
            value={draft.dnat.mode}
            items={{
              none: t("rule.dnat.none"),
              fixed: t("rule.dnat.fixed"),
              follow: t("rule.dnat.follow"),
            }}
            errors={dModeErr}
            onChange={(mode) => set({ dnat: { ...draft.dnat, mode } })}
          />
          {draft.dnat.mode !== "none" && (
            <TextField
              label={t("rule.dnatHost")}
              value={draft.dnat.host}
              errors={dHostErr}
              mono
              placeholder="192.168.77.10"
              onChange={(host) => set({ dnat: { ...draft.dnat, host: host.trim() } })}
            />
          )}
          {draft.dnat.mode === "fixed" && (
            <NumberField
              label={t("rule.dnatPort")}
              value={draft.dnat.port}
              errors={dPortErr}
              onChange={(port) => set({ dnat: { ...draft.dnat, port: Math.min(port, 65535) } })}
            />
          )}
          {draft.dnat.mode === "follow" && (
            <div className="grid content-start gap-1.5">
              <span className="text-sm font-medium text-kumo-strong">{t("rule.dnatPort")}</span>
              <span className="flex h-9 items-center text-sm text-kumo-subtle">{t("rule.dnatPortFollow")}</span>
            </div>
          )}
        </div>
        <p className="text-xs text-kumo-subtle">{t(`rule.dnat.${draft.dnat.mode}Desc`)}</p>
      </SectionCard>

      <SectionCard
        title={t("rule.flow")}
        description={t("rule.flowDesc")}
        action={
          <AddStepMenu
            taken={draft.steps.map((x) => x.id)}
            onAdd={(step) => {
              set({ steps: [...draft.steps, step] });
              toggle(step.$key!, true);
            }}
          />
        }
      >
        <div ref={flowRef} className="grid gap-4">
          <FlowDiagram
            rule={draft}
            live={live}
            event={live?.last_event ?? null}
            running={Object.values(tests).some((x) => x.running)}
            onSelect={openStep}
          />
          {draft.steps.length === 0 && <p className="text-sm text-kumo-subtle">{t("rule.noSteps")}</p>}
          {STAGES.map((stage) => {
            const items = draft.steps.flatMap((x, i) => (x.stage === stage ? [i] : []));
            if (items.length === 0) return null;
            return (
              <section key={stage} className="grid gap-2">
                <div className="grid gap-0.5">
                  <h3 className="text-sm font-medium text-kumo-strong">{t(`stage.${stage}`)}</h3>
                  <p className="text-xs text-kumo-subtle">{t(`stage.${stage}Desc`)}</p>
                </div>
                <ol className="grid gap-3">
                  {items.map((i, k) => {
                    const a = draft.steps[i];
                    const key = a.$key ?? String(i);
                    return (
                      <StepRow
                        key={key}
                        rowKey={key}
                        step={a}
                        first={k === 0}
                        last={k === items.length - 1}
                        expanded={open.has(key)}
                        issues={issuesUnder(issues, `rules.${index}.steps.${i}`)}
                        test={tests[a.id]}
                        onEnabled={(enabled) => setStep(i, { ...a, enabled })}
                        onToggle={() => toggle(key, !open.has(key))}
                        onMove={(dir) => set({ steps: moveStep(draft.steps, i, dir) })}
                        onDelete={() => set({ steps: draft.steps.filter((_, j) => j !== i) })}
                        onTest={(anchor) => {
                          if (dirty || !saved?.steps.some((x) => x.id === a.id)) {
                            setConfirm({ kind: "saveTest", stepId: a.id, anchor });
                          } else void runTest(a.id, a.timeout);
                        }}
                      >
                        <StepEditor
                          step={a}
                          refs={stepSecrets(draft, a)}
                          clear={clear}
                          issues={issuesUnder(issues, `rules.${index}.steps.${i}`)}
                          onChange={(next) => setStep(i, next)}
                          onClear={addClear}
                          onUndoClear={undoClear}
                        />
                      </StepRow>
                    );
                  })}
                </ol>
              </section>
            );
          })}
          <AlertsField alerts={draft.alerts} issues={map} onChange={(alerts) => set({ alerts })} />
        </div>
      </SectionCard>

      <SectionCard
        title={t("rule.advanced")}
        description={t("rule.advancedDesc")}
        action={
          <Button size="sm" variant="secondary" aria-expanded={advancedOpen} onClick={() => setAdvanced(!advancedOpen)}>
            {advancedOpen ? t("common.collapse") : t("common.expand")}
          </Button>
        }
      >
        {advancedOpen && (
          <div className="grid gap-4 @md:grid-cols-2">
            <TextField
              label={t("rule.id")}
              value={draft.id}
              errors={idErr}
              mono
              description={saved ? t("rule.idChangeDesc") : t("field.idDesc")}
              onChange={(id) => {
                setIdTouched(true);
                set({ id });
              }}
            />
            <NumberField
              label={t("rule.keepaliveInterval")}
              value={draft.keepalive_interval}
              errors={kaErr}
              description={t(draft.proto === "tcp" ? "rule.keepaliveIntervalTcp" : "rule.keepaliveIntervalUdp")}
              onChange={(keepalive_interval) => set({ keepalive_interval })}
            />
            <NumberField
              label={t("rule.probeInterval")}
              value={draft.probe_interval}
              errors={probeErr}
              description={t("rule.probeIntervalDesc")}
              onChange={(probe_interval) => set({ probe_interval })}
            />
            <NumberField
              label={t("rule.timeout")}
              value={draft.timeout}
              errors={toErr}
              description={t("rule.timeoutDesc")}
              onChange={(timeout) => set({ timeout })}
            />
            <NumberField
              label={t("rule.retryInterval")}
              value={draft.retry_interval}
              errors={retryErr}
              description={t("rule.retryIntervalDesc")}
              onChange={(retry_interval) => set({ retry_interval })}
            />
          </div>
        )}
      </SectionCard>

      {saved && <EventsCard ruleId={saved.id} />}

      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-kumo-line bg-kumo-base p-4">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 ? (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={otherIssues} />
            </>
          ) : (
            <span className="text-xs text-kumo-subtle">{dirty ? t("save.dirtyHint") : t("save.cleanHint")}</span>
          )}
          {config && (
            <RestartHint after={{ ...config, rules: config.rules.map((r, i) => (i === savedIndex ? draft : r)) }} />
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="secondary" onClick={onClose}>
            {dirty ? t("common.cancel") : t("common.close")}
          </Button>
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>

      <ConfirmDialog
        open={confirm !== null}
        anchor={confirm?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setConfirm(null);
        }}
        title={t("rule.saveFirst")}
        description={t("rule.saveFirstDesc")}
        confirmLabel={t("rule.saveAndTest")}
        onConfirm={async () => {
          const c = confirm;
          setConfirm(null);
          if (!c) return;
          const step = draft.steps.find((x) => x.id === c.stepId);
          if (await save()) void runTest(c.stepId, step?.timeout ?? 20);
        }}
      />
    </div>
  );
}

function StepRow({
  rowKey,
  step: a,
  first,
  last,
  expanded,
  issues,
  test,
  onEnabled,
  onToggle,
  onMove,
  onDelete,
  onTest,
  children,
}: {
  rowKey: string;
  step: Step;
  first: boolean;
  last: boolean;
  expanded: boolean;
  issues: Map<string, string[]>;
  test: Test | undefined;
  onEnabled: (on: boolean) => void;
  onToggle: () => void;
  onMove: (dir: -1 | 1) => void;
  onDelete: () => void;
  onTest: (anchor: HTMLElement) => void;
  children: ReactNode;
}) {
  const { config, lang, t } = useApp();
  const name = stepLabel(a, config, lang);
  return (
    <li data-step={rowKey} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-3">
          <Switch
            aria-label={t("rule.stepEnabled", { name })}
            checked={a.enabled}
            disabled={a.review}
            onCheckedChange={onEnabled}
          />
          <div className="grid min-w-0 gap-0.5">
            <span className="flex flex-wrap items-center gap-2">
              <span data-raw-value="true" className="truncate font-medium text-kumo-strong">{name}</span>
              {a.review && <Badge variant="warning">{t("step.review.badge")}</Badge>}
              {issues.size > 0 && <Badge variant="error">{t("rule.stepHasIssues")}</Badge>}
            </span>
            <span className="text-xs text-kumo-subtle">
              {translateOr(lang, "step.type", a.type)} · <span data-raw-value="true" className="font-mono">{a.id}</span>
            </span>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            size="sm"
            shape="square"
            variant="ghost"
            aria-label={t("rule.moveUp", { name })}
            disabled={first}
            onClick={() => onMove(-1)}
          >
            <ArrowUpIcon size={14} aria-hidden />
          </Button>
          <Button
            size="sm"
            shape="square"
            variant="ghost"
            aria-label={t("rule.moveDown", { name })}
            disabled={last}
            onClick={() => onMove(1)}
          >
            <ArrowDownIcon size={14} aria-hidden />
          </Button>
          <Button
            size="sm"
            variant="secondary"
            loading={test?.running}
            disabled={test?.running || a.review}
            onClick={(e) => onTest(e.currentTarget)}
          >
            {t("rule.test")}
          </Button>
          <Button size="sm" variant="secondary" aria-expanded={expanded} onClick={onToggle}>
            {expanded ? t("common.collapse") : t("common.edit")}
          </Button>
          <Button size="sm" variant="secondary" onClick={onDelete}>
            {t("common.delete")}
          </Button>
        </div>
      </div>
      {test && !test.running && (test.result || test.error) && (
        <div className="grid gap-1 rounded-lg border border-kumo-line bg-kumo-recessed px-3 py-2 text-sm">
          {test.result ? (
            <>
              <span className="flex flex-wrap items-center gap-2">
                <span className="font-medium text-kumo-strong">{t("rule.testResult")}</span>
                <StatusBadge status={test.result.status} />
                <span className="text-xs text-kumo-subtle">
                  {t("events.attempts", { n: test.result.attempts, ms: test.result.ms })}
                </span>
              </span>
              {test.result.message && (
                <span data-raw-value="true" className="text-xs break-all text-kumo-default">
                  {test.result.message}
                </span>
              )}
            </>
          ) : (
            <span role="alert" className="text-kumo-danger">{test.error}</span>
          )}
        </div>
      )}
      {expanded && <div className="border-t border-kumo-line pt-4">{children}</div>}
    </li>
  );
}

/** "添加步骤": steps grouped by the stage they run in. A popover of buttons, not
 * a Kumo DropdownMenu, which would add about 40 KB of menu code. */
function AddStepMenu({ taken, onAdd }: { taken: string[]; onAdd: (step: Step) => void }) {
  const { config, lang, overlays, setTab, t } = useApp();
  const [open, setOpen] = useState(false);
  const apps = config?.apps ?? [];
  const add = (step: Step) => {
    setOpen(false);
    onAdd(step);
  };
  const item = (key: string, label: ReactNode, onClick: () => void) => (
    <li key={key}>
      <button
        type="button"
        className="flex w-full cursor-pointer items-baseline gap-2 rounded-md px-2 py-1.5 text-start text-sm text-kumo-default hover:bg-kumo-tint focus-visible:bg-kumo-tint focus-visible:outline-none"
        onClick={onClick}
      >
        {label}
      </button>
    </li>
  );
  const appItems = (stage: "sync" | "publish") =>
    apps
      .filter((a) => appStage(a.type) === stage)
      .map((app) =>
        item(
          app.$key ?? app.id,
          <>
            <span data-raw-value="true">{app.name || app.id}</span>
            {(app.name || app.id) !== translateOr(lang, "apps.type", app.type) && (
              <span className="text-xs text-kumo-subtle">{translateOr(lang, "apps.type", app.type)}</span>
            )}
          </>,
          () => add({ ...newStep("app", stage, taken, app.id), id: uniqueId(app.id, taken, "app") }),
        ),
      );
  const group = (stage: Step["stage"], items: ReactNode[]) => (
    <div className="grid gap-0.5">
      <span className="px-2 text-xs text-kumo-subtle">{t(`stage.${stage}`)}</span>
      <ul className="grid">{items}</ul>
    </div>
  );
  return (
    <Popover.Root modal={false} open={open} onOpenChange={setOpen}>
      <Popover.Trigger
        render={(props) => (
          <Button {...props} size="sm" variant="secondary">
            {t("rule.addStep")}
          </Button>
        )}
      />
      <Popover.Content
        container={overlays}
        positionMethod="fixed"
        side="bottom"
        align="start"
        className="z-50 w-64 max-w-[calc(100vw-2rem)] p-2"
      >
        <div className="grid gap-2">
          {group("sync", [
            ...appItems("sync"),
            item("custom-sync", t("rule.addStep.customSync"), () => add(newStep("http", "sync", taken))),
          ])}
          {group("publish", [
            ...appItems("publish"),
            item("gist", t("step.type.gist"), () => add(newStep("gist", "publish", taken))),
            item("custom-publish", t("rule.addStep.customPublish"), () => add(newStep("http", "publish", taken))),
          ])}
          {group("notify", [item("notify", t("step.type.notify"), () => add(newStep("notify", "notify", taken)))])}
          <ul className="grid border-t border-kumo-line pt-2">
            {item("new-app", t("rule.addStep.newApp"), () => {
              setOpen(false);
              setTab("apps");
            })}
          </ul>
        </div>
      </Popover.Content>
    </Popover.Root>
  );
}

/** The failure branch: where system notifications for this rule go. */
function AlertsField({
  alerts,
  issues,
  onChange,
}: {
  alerts: Alerts;
  issues: Map<string, string[]>;
  onChange: (a: Alerts) => void;
}) {
  const { config, t } = useApp();
  const modeErr = useIssueTexts(fieldIssues(issues, "alerts.mode"));
  const chErr = useIssueTexts(fieldIssues(issues, "alerts.channels"));
  const defaults = config?.notify.channels ?? [];
  const toggle = (id: string, on: boolean) =>
    onChange({ ...alerts, channels: on ? [...alerts.channels.filter((c) => c !== id), id] : alerts.channels.filter((c) => c !== id) });
  return (
    <div className="grid gap-3 border-t border-kumo-line pt-4">
      <SelectField<AlertMode>
        label={t("rule.alerts")}
        className="@md:w-72"
        value={alerts.mode}
        items={{ global: t("rule.alerts.global"), custom: t("rule.alerts.custom"), off: t("rule.alerts.off") }}
        errors={modeErr}
        onChange={(mode) =>
          onChange({ mode, channels: mode === "custom" && alerts.channels.length === 0 ? [...defaults] : alerts.channels })
        }
      />
      <p className="text-xs text-kumo-subtle">{t("rule.alertsDesc")}</p>
      {alerts.mode === "global" && (
        <p className="text-sm text-kumo-default">
          {defaults.length > 0 ? t("rule.alerts.globalDesc", { names: channelNames(config, defaults) }) : t("notify.off")}
        </p>
      )}
      {alerts.mode === "custom" && (
        <Field label={t("rule.alerts.channels")} errors={chErr}>
          {(config?.channels.length ?? 0) === 0 ? (
            <span className="text-sm text-kumo-subtle">{t("notify.noChannels")}</span>
          ) : (
            <div className="flex flex-wrap gap-x-5 gap-y-2">
              {config!.channels.map((ch) => (
                <Checkbox
                  key={ch.$key ?? ch.id}
                  className={CHECKBOX_RING}
                  label={<span data-raw-value="true">{ch.name || ch.id}</span>}
                  checked={alerts.channels.includes(ch.id)}
                  onCheckedChange={(on) => toggle(ch.id, on === true)}
                />
              ))}
            </div>
          )}
        </Field>
      )}
    </div>
  );
}

function EventsCard({ ruleId }: { ruleId: string }) {
  const { call, status, t, tError } = useApp();
  const [events, setEvents] = useState<EventRecord[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lastEvent = status?.rules.find((r) => r.id === ruleId)?.last_event?.time ?? 0;

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const reply = await call<{ events: EventRecord[] }>("events", { rule: ruleId });
      setEvents(reply.events);
    } catch (e) {
      setError(tError(e));
    } finally {
      setLoading(false);
    }
  }
  // Reload when the daemon reports a newer event.
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ruleId, lastEvent]);

  return (
    <SectionCard
      title={t("events.title")}
      description={t("events.desc")}
      action={
        <Button size="sm" variant="secondary" loading={loading} disabled={loading} onClick={() => void load()}>
          {t("common.refresh")}
        </Button>
      }
    >
      {error && <Banner variant="error" size="sm" role="alert" title={error} />}
      {events && events.length === 0 && <p className="text-sm text-kumo-subtle">{t("events.none")}</p>}
      {events && events.length > 0 && (
        <ol className="grid max-h-[32rem] divide-y divide-kumo-line overflow-y-auto rounded-lg border border-kumo-line bg-kumo-recessed p-3">
          {events.map((ev, i) => (
            <EventItem key={`${ev.time}-${i}`} ev={ev} />
          ))}
        </ol>
      )}
    </SectionCard>
  );
}

