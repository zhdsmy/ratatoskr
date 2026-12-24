// Editor for one rule, what most rules need first: the basics with the
// forwarding, what runs after the address changes, notifications, and last,
// folded, the settings that rarely change. Saving submits the whole config
// with this rule replaced (ui-rpc.md `save`). Run history lives in the rule
// list's run record.
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { ArrowDownIcon } from "@phosphor-icons/react/dist/csr/ArrowDown";
import { ArrowLeftIcon } from "@phosphor-icons/react/dist/csr/ArrowLeft";
import { ArrowUpIcon } from "@phosphor-icons/react/dist/csr/ArrowUp";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Popover } from "@cloudflare/kumo/components/popover";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp, type SaveOutcome } from "../../app/context";
import { RpcError } from "../../core/rpc";
import { Advanced } from "../../components/Advanced";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { RestartHint, StatusBadge, StepReason } from "../../components/Bits";
import { CHECKBOX_RING } from "../../components/checkbox";
import { HostPicker } from "../../components/HostPicker";
import {
  describedBy,
  Field,
  IssueList,
  ListField,
  NumberField,
  parseWhole,
  SelectField,
  SwitchRow,
  TextField,
  useErrorFocus,
  useIssueTexts,
} from "../../components/Fields";
import { SectionCard } from "../../components/SectionCard";
import {
  appStage,
  carryKeys,
  channelNames,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  moveStep,
  newStep,
  receivers,
  slugify,
  stepLabel,
  stepSecrets,
  stripMeta,
  uniqueId,
  unmarkedWebhook,
} from "../../core/config";
import { hasKey, translateOr, type MessageKey } from "../../i18n";
import type { AlertMode, Alerts, Dnat, Issue, Proto, Rule, Stage, Step, StepResult, TestRefused } from "../../core/types";
import { isCustom, STEP_FIELDS, StepEditor, usePolicySummary } from "./StepEditor";

const RULE_FIELDS =
  /^(id|name|note|local_port|interface|stun_servers(\.\d+)?|keepalive_interval|probe_interval|timeout|retry_interval|dnat\.(mode|host|port)|alerts\.(mode|channels(\.\d+)?))$/;
const ADVANCED_FIELDS =
  /^(id|local_port|interface|stun_servers(\.\d+)?|keepalive_hosts(\.\d+)?|keepalive_interval|probe_interval|timeout|retry_interval)$/;

/**
 * Does the rule editor show this issue (path relative to `rules.<i>`)? Only
 * fields it renders for `rule` count; the rest is listed by the save button.
 */
export function ruleClaims(rest: string, rule: Rule): boolean {
  if (RULE_FIELDS.test(rest)) {
    if (rest === "dnat.host" && rule.dnat.mode === "none") return false;
    if (rest === "dnat.port" && rule.dnat.mode !== "fixed") return false;
    if (rest.startsWith("alerts.channels") && rule.alerts.mode !== "custom") return false;
    return true;
  }
  if (/^keepalive_hosts(\.\d+)?$/.test(rest)) return rule.proto === "tcp";
  const m = /^steps\.(\d+)\.(.+)$/.exec(rest);
  if (!m) return false;
  const step = rule.steps[Number(m[1])];
  // A step awaiting review shows only its content until confirmed.
  return step !== undefined && !step.review && STEP_FIELDS.test(m[2]);
}

/** Steps that write to another system; testing one runs it for real. */
const WRITES = new Set(["http", "gist", "ssh", "script", "app"]);

/** Longest wait for `test_step`: the daemon gives up after 900 s. */
const TEST_WAIT_MS = 960_000;
// `config_stale`: the daemon has the confirmed file but not loaded yet. Ask again, without a new confirmation.
const STALE_RETRY_MS = 2_000;
const STALE_RETRIES = 3;

/** A test result belongs to one request and to the step as it was saved then, in that config version. */
type Test = { seq: number; snapshot: string; running: boolean; result?: StepResult; error?: string };
/**
 * A test waiting for the user's word. `version` is the config shown when it
 * opened: the test runs only on that version. `warn` names webhook channels
 * that cannot tell a test from a real notice.
 */
type Confirm = { stepKey: string; anchor: HTMLElement; save: boolean; write: boolean; version: string; warn: string } | null;

export function RuleEditor({
  initial,
  initialIssues,
  onClose,
  onRenamed,
  onShowRecord,
}: {
  initial: Rule;
  initialIssues?: Issue[];
  /** Leave the editor; `id` is the rule as it is saved, none when it is not (any more). */
  onClose: (id?: string) => void;
  /** A save changed the rule's ID. */
  onRenamed: (from: string, to: string) => void;
  /** Leave the editor for the rule's run record. */
  onShowRecord: (id: string) => void;
}) {
  const {
    config, data, status, running, statusLive, lang, savedSecrets, configStale, configConflict, saveConfig, waitMapped,
    reload, call, setDirty, confirmDiscard, refusedTest, notify, t, tError,
  } = useApp();
  const [box, focusError] = useErrorFocus();
  const [draft, setDraft] = useState<Rule>(initial);
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>(initialIssues ?? []);
  const [saving, setSaving] = useState(false);
  const [conflict, setConflict] = useState(false);
  const [open, setOpen] = useState<Set<string>>(() => {
    // Issues handed over (a failed toggle) open their steps.
    const keys = new Set<string>();
    for (const i of initialIssues ?? []) {
      const m = /^rules\.\d+\.steps\.(\d+)\./.exec(i.path);
      const key = m ? initial.steps[Number(m[1])]?.$key : undefined;
      if (key) keys.add(key);
    }
    return keys;
  });
  const [customServers, setCustomServers] = useState(initial.stun_servers.length > 0);
  const [customHosts, setCustomHosts] = useState(initial.keepalive_hosts.length > 0);
  const [tests, setTests] = useState<Record<string, Test>>({});
  const testSeq = useRef(0);
  const [confirm, setConfirm] = useState<Confirm>(null);
  const [adoptId, setAdoptId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<{ anchor: HTMLElement; issues?: Issue[] } | null>(null);

  // The saved copy of this rule, matched by its loaded ID.
  const savedIndex = config?.rules.findIndex((r) => draft.$orig !== undefined && r.id === draft.$orig) ?? -1;
  const saved = savedIndex >= 0 ? config!.rules[savedIndex] : null;
  const index = savedIndex >= 0 ? savedIndex : (config?.rules.length ?? 0);
  const dirty = saved === null || differs(draft, saved) || clear.size > 0;
  const live = saved ? (status?.rules.find((r) => r.id === saved.id) ?? null) : null;

  useEffect(() => {
    setDirty("rule-editor", dirty);
  }, [dirty, setDirty]);
  useEffect(() => () => setDirty("rule-editor", false), [setDirty]);

  // After a save, continue with the reloaded copy (fresh `$orig` and secret
  // list), keeping this editor's row keys so open steps stay open.
  useEffect(() => {
    if (!adoptId || !config) return;
    const fresh = config.rules.find((r) => r.id === adoptId);
    if (fresh) {
      setDraft((d) => ({ ...fresh, $key: d.$key, steps: carryKeys(fresh.steps, d.steps) }));
      setIdTouched(true);
      setClear(new Set());
      setIssues([]);
    }
    setAdoptId(null);
  }, [config, adoptId]);

  const map = useMemo(() => issuesUnder(issues, `rules.${index}`), [issues, index]);
  const otherIssues = issues.filter((i) => {
    const head = `rules.${index}.`;
    return !(i.path.startsWith(head) && ruleClaims(i.path.slice(head.length), draft));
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
  const addClear = (path: string) => setClear((c) => new Set([...c, path]));
  const undoClear = (path: string) =>
    setClear((c) => {
      const next = new Set(c);
      next.delete(path);
      return next;
    });

  function leave(then: () => void) {
    if (dirty && !confirmDiscard(["rule-editor"])) return;
    setDirty("rule-editor", false);
    then();
  }

  async function save(): Promise<SaveOutcome> {
    if (!config) return null;
    setSaving(true);
    setConflict(false);
    const before = saved?.id ?? null;
    try {
      const rules = [...config.rules];
      if (savedIndex >= 0) rules[savedIndex] = draft;
      else rules.push(draft);
      const out = await saveConfig({ ...config, rules }, clearList(clear, savedSecrets), config);
      if (!out) return null;
      if (!out.saved) {
        if (out.reason === "conflict") setConflict(true);
        if (out.reason) return out;
        setIssues(out.issues);
        // Open every step that has an issue (the advanced settings open by
        // themselves), then focus the first invalid field.
        const bad = new Set(open);
        for (const i of out.issues) {
          const m = new RegExp(`^rules\\.${index}\\.steps\\.(\\d+)\\.`).exec(i.path);
          const a = m ? draft.steps[Number(m[1])] : undefined;
          if (a?.$key) bad.add(a.$key);
        }
        setOpen(bad);
        focusError();
        notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
        return out;
      }
      if (before !== null && before !== draft.id) onRenamed(before, draft.id);
      // The read-back failed: keep the draft; the page asks for a reload.
      if (out.loaded) setAdoptId(draft.id);
      return out;
    } finally {
      setSaving(false);
    }
  }

  async function remove(anchor: HTMLElement) {
    if (!config || !saved) return;
    setSaving(true);
    const out = await saveConfig({ ...config, rules: config.rules.filter((r) => r.id !== saved.id) }, [], config);
    setSaving(false);
    if (out?.saved) return onClose();
    if (out?.reason === "conflict") setConflict(true);
    setDeleting(out && !out.reason ? { anchor, issues: out.issues } : null);
  }

  /** The test identity of `step` in config `version`: a new version (even a secret-only save) drops old results. */
  const snapOf = (step: Step, version = data?.config_version ?? "") => `${version}|${JSON.stringify(stripMeta(step))}`;

  /** Runs saved `step` once, only on config `version` (the one the user confirmed or a save just wrote). */
  async function runTest(step: Step, version: string) {
    const key = step.$key ?? step.id;
    const seq = ++testSeq.current;
    const snapshot = snapOf(step, version);
    const before = draftRef.current;
    setTests((s) => ({ ...s, [key]: { seq, snapshot, running: true } }));
    const done = (patch: Partial<Test>) =>
      setTests((s) => (s[key]?.seq === seq ? { ...s, [key]: { ...s[key], ...patch, running: false } } : s));
    try {
      const input = { rule: before.id, step: step.id, config_version: version };
      let result: StepResult | TestRefused | undefined;
      for (let tries = STALE_RETRIES; result === undefined; tries--) {
        try {
          result = await call<StepResult | TestRefused>("test_step", input, { async: true, timeoutMs: TEST_WAIT_MS });
        } catch (e) {
          if (tries === 0 || !(e instanceof RpcError) || e.code !== "config_stale") throw e;
          await new Promise((r) => setTimeout(r, STALE_RETRY_MS));
        }
      }
      if (await refusedTest(result)) {
        done({ error: t("test.conflict") });
        // Nothing unsaved: continue with the rule as it is saved now.
        if (!differs(draftRef.current, before)) setAdoptId(before.id);
      } else done({ result: result as StepResult });
    } catch (e) {
      done({ error: tError(e) });
    }
  }

  async function saveThenTest(stepKey: string) {
    const out = await save();
    const step = draft.steps.find((x) => x.$key === stepKey);
    if (!out?.saved || !step) return;
    const fail = (error: string) =>
      setTests((s) => ({ ...s, [stepKey]: { seq: ++testSeq.current, snapshot: snapOf(step, out.version), running: false, error } }));
    // Run only what was written, read back and loaded by the daemon.
    if (!out.loaded || out.data?.config_version !== out.version) return fail(t("rule.testNotRead"));
    if (out.reloaded !== true) return fail(t(out.reloaded === false ? "err.not_running" : "rule.testNotReloaded"));
    // A restarted session first needs a mapping; without one in time, nothing runs.
    const mine = out.restarted.find((r) => r.id === draft.id);
    if (mine) {
      setTests((s) => ({ ...s, [stepKey]: { seq: ++testSeq.current, snapshot: "", running: true } }));
      const st = await waitMapped(mine);
      if (!st) return fail(t("rule.testNoSession"));
    }
    // A saved script is redacted on readback. Bind the test result to
    // that version and representation, like the newly adopted draft.
    const savedStep = out.data.config.rules.find((r) => r.id === draft.id)?.steps.find((s) => s.id === step.id);
    if (savedStep) void runTest({ ...savedStep, $key: step.$key }, out.version);
  }

  /** Why `step` cannot be tested now, as an `err.*` code; null when it can. */
  function blocked(step: Step): string | null {
    if (step.review) return "needs_review";
    if (!draft.enabled || !step.enabled) return "disabled";
    if (live?.busy) return "busy";
    // Every step, notify steps too, runs only with the mapping the daemon holds now.
    if (!live?.current) return dirty ? null : !running ? "not_running" : !statusLive ? "status_unconfirmed" : "no_mapping";
    return null;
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

  const general = config?.general;
  // A refused field, or a box without a number in range, keeps the advanced settings open.
  const advancedIssue =
    [...map.keys()].some((k) => ADVANCED_FIELDS.test(k) && (draft.proto === "tcp" || !k.startsWith("keepalive_hosts"))) ||
    [draft.local_port, draft.keepalive_interval, draft.probe_interval, draft.timeout, draft.retry_interval].some(Number.isNaN);
  const takenIds = (config?.rules ?? []).filter((_, i) => i !== savedIndex).map((r) => r.id);
  const savedStepIds = new Set(saved?.steps.map((x) => x.$orig ?? x.id) ?? []);
  // A new step never takes the ID of a saved one, even after that one was removed from the draft.
  const takenSteps = [...draft.steps.map((x) => x.id), ...savedStepIds];

  const row = (i: number, siblings: number[]) => {
    const a = draft.steps[i];
    const key = a.$key ?? String(i);
    const k = siblings.indexOf(i);
    const test = tests[key];
    const savedStep = saved?.steps.find((x) => x.id === a.id && a.$orig === x.id);
    const current = savedStep !== undefined && !differs(a, savedStep) && snapOf(a) === test?.snapshot;
    const why = blocked(a);
    return (
      <StepRow
        key={key}
        step={a}
        canMove={siblings.length > 1}
        first={k === 0}
        last={k === siblings.length - 1}
        expanded={open.has(key)}
        issues={issuesUnder(issues, `rules.${index}.steps.${i}`)}
        test={test && (test.running || current) ? test : undefined}
        blocked={why}
        onEnabled={(enabled) => setStep(i, { ...a, enabled })}
        onToggle={() => toggle(key, !open.has(key))}
        onMove={(dir) => set({ steps: moveStep(draft.steps, i, dir) })}
        onDelete={() => set({ steps: draft.steps.filter((_, j) => j !== i) })}
        onTest={(anchor) => {
          const unsaved = dirty || savedStep === undefined;
          const write = WRITES.has(a.type);
          // A test through a webhook that cannot mark it as one is said before it goes out.
          const warn = config ? channelNames(config, receivers(config, draft, a).filter((id) => unmarkedWebhook(config.channels.find((c) => c.id === id)))) : "";
          const version = data?.config_version ?? "";
          if (unsaved || write || warn) setConfirm({ stepKey: key, anchor, save: unsaved, write, version, warn });
          else void runTest(a, version);
        }}
      >
        <StepEditor
          step={a}
          ruleId={saved?.id ?? null}
          dnat={draft.dnat}
          onDnat={(dnat) => set({ dnat })}
          refs={stepSecrets(draft, a)}
          clear={clear}
          isNew={a.$orig === undefined || !savedStepIds.has(a.$orig)}
          issues={issuesUnder(issues, `rules.${index}.steps.${i}`)}
          onChange={(next) => setStep(i, next)}
          onClear={addClear}
          onUndoClear={undoClear}
        />
      </StepRow>
    );
  };

  const stepsOf = (stage: Stage) => draft.steps.flatMap((x, i) => (x.stage === stage ? [i] : []));
  const notifySteps = stepsOf("notify");
  const confirmStep = confirm ? draft.steps.find((x) => x.$key === confirm.stepKey) : undefined;
  const warnText = confirm?.warn ? t("channel.webhook.testWarn", { names: confirm.warn }) : "";

  return (
    <div ref={box} className="grid gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={() => leave(() => onClose(saved?.id))}>
            <ArrowLeftIcon size={14} aria-hidden />
            {t("rules.back")}
          </Button>
          <h2 className="min-w-0 text-base font-semibold break-words text-kumo-strong">
            {saved ? t("rules.editTitle", { name: saved.name || saved.id }) : t("rules.newTitle")}
          </h2>
          {dirty && <Badge variant="warning">{t("common.unsaved")}</Badge>}
        </div>
        {saved && (
          <Button size="sm" variant="secondary" onClick={() => leave(() => onShowRecord(saved.id))}>
            {t("rule.showRecord")}
          </Button>
        )}
      </div>

      {/* Nothing can change while a save is on its way, so the reply never drops new input. */}
      <fieldset disabled={saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
        <SectionCard title={t("rule.basic")} description={t("rule.basicDesc")}>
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
              description={t("rule.protoDesc")}
              onChange={(proto) => set({ proto })}
            />
          </div>
          <SwitchRow
            label={t("rule.enabled")}
            description={t("rule.enabledDesc")}
            checked={draft.enabled}
            onChange={(enabled) => set({ enabled })}
          />
          <ForwardField dnat={draft.dnat} issues={map} onChange={(dnat) => set({ dnat })} />
        </SectionCard>

        <SectionCard
          title={t("rule.actions")}
          description={t("rule.actionsDesc")}
          action={
            <AddStepMenu
              taken={takenSteps}
              onAdd={(step) => {
                set({ steps: [...draft.steps, step] });
                toggle(step.$key!, true);
              }}
            />
          }
        >
          {notifySteps.length === draft.steps.length && <p className="text-sm text-kumo-subtle">{t("rule.noActions")}</p>}
          {(["sync", "publish"] as const).map((stage) => {
            const steps = stepsOf(stage);
            return (
              steps.length > 0 && (
                <section key={stage} className="grid gap-2">
                  <PartTitle title={t(`stage.${stage}`)} desc={t(`stage.${stage}Desc`)} />
                  <ol className="grid gap-3">{steps.map((i) => row(i, steps))}</ol>
                </section>
              )
            );
          })}
        </SectionCard>

        <SectionCard title={t("rule.notifySection")} description={t("rule.notifySectionDesc")}>
          <div className="grid gap-6 @2xl:grid-cols-2">
            <section className="grid content-start gap-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <PartTitle title={t("rule.success")} desc={t("rule.successDesc")} />
                <Button
                  variant="secondary"
                  onClick={() => {
                    // Without default channels the user picks one in the opened step.
                    const step = newStep("notify", "notify", takenSteps);
                    set({ steps: [...draft.steps, step] });
                    toggle(step.$key!, true);
                  }}
                >
                  {t("rule.addNotify")}
                </Button>
              </div>
              {!notifySteps.some((i) => draft.steps[i].enabled) && draft.alerts.mode !== "off" && (
                <p className="text-xs text-kumo-subtle">{t("rule.successOffAlertsOn")}</p>
              )}
              {notifySteps.length === 0 ? (
                <p className="text-sm text-kumo-subtle">{t("rule.successOff")}</p>
              ) : (
                <ol className="grid gap-3">{notifySteps.map((i) => row(i, notifySteps))}</ol>
              )}
            </section>
            <section className="grid content-start gap-3">
              <PartTitle title={t("rule.alertsTitle")} />
              <AlertsField alerts={draft.alerts} issues={map} onChange={(alerts) => set({ alerts })} />
            </section>
          </div>
          <TextField
            label={t("rule.note")}
            value={draft.note}
            errors={noteErr}
            placeholder={t("rule.notePlaceholder")}
            description={t("rule.noteDesc", { n: [...draft.note].length })}
            onChange={(note) => set({ note: note.replace(/[\u0000-\u001f\u007f]/g, "") })}
          />
        </SectionCard>

        <Advanced
          title={t("common.advanced")}
          summary={t("common.advancedHint")}
          // The home page sends a port in use and a missing second server here.
          defaultOpen={live?.phase === "conflict" || !!live?.quorum?.warning}
          forceOpen={advancedIssue}
        >
          <div className="grid gap-4 @md:grid-cols-2">
            <NumberField
              label={t("rule.localPort")}
              value={draft.local_port}
              errors={portErr}
              min={1}
              max={65535}
              description={t("rule.localPortDesc")}
              onChange={(local_port) => set({ local_port })}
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
          </div>
          <SelectField<"inherit" | "custom">
            label={t("rule.servers")}
            className="@md:w-72"
            value={customServers ? "custom" : "inherit"}
            items={{ inherit: t("rule.inherit", { n: general?.stun_servers.length ?? 0 }), custom: t("rule.custom") }}
            description={t("rule.serversDesc")}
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
                description={t("rule.keepaliveHostsDesc")}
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
          <div className="grid gap-4 @md:grid-cols-2">
            <NumberField
              label={t("rule.keepaliveInterval")}
              value={draft.keepalive_interval}
              errors={kaErr}
              min={1}
              max={3600}
              description={t("rule.keepaliveIntervalDesc")}
              onChange={(keepalive_interval) => set({ keepalive_interval })}
            />
            <NumberField
              label={t("rule.probeInterval")}
              value={draft.probe_interval}
              errors={probeErr}
              min={30}
              max={86400}
              description={t("rule.probeIntervalDesc")}
              onChange={(probe_interval) => set({ probe_interval })}
            />
            <NumberField
              label={t("rule.timeout")}
              value={draft.timeout}
              errors={toErr}
              min={1}
              max={30}
              description={t("rule.timeoutDesc")}
              onChange={(timeout) => set({ timeout })}
            />
            <NumberField
              label={t("rule.retryInterval")}
              value={draft.retry_interval}
              errors={retryErr}
              min={1}
              max={3600}
              description={t("rule.retryIntervalDesc")}
              onChange={(retry_interval) => set({ retry_interval })}
            />
          </div>
        </Advanced>
      </fieldset>

      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-kumo-line bg-kumo-base p-4">
        <div className="grid min-w-0 flex-1 gap-1">
          {(conflict || configConflict) && (
            <Banner
              variant="error"
              role="alert"
              size="sm"
              title={t("save.conflict")}
              description={
                <Button size="sm" variant="secondary" onClick={() => void reload().then((d) => d && setConflict(false))}>
                  {t("save.reloadConfig")}
                </Button>
              }
            />
          )}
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
          {saved && (
            <Button variant="secondary-destructive" disabled={saving} onClick={(e) => setDeleting({ anchor: e.currentTarget })}>
              {t("rules.delete")}
            </Button>
          )}
          <Button variant="secondary" onClick={() => leave(() => onClose(saved?.id))}>
            {dirty ? t("common.cancel") : t("common.close")}
          </Button>
          <Button
            variant="primary"
            loading={saving}
            disabled={saving || !dirty || configStale}
            onClick={() => void save()}
          >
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
        title={
          confirm?.write
            ? t("rule.runOnceConfirm", { name: confirmStep ? stepLabel(confirmStep, config, lang) : "" })
            : confirm?.save ? t("rule.saveFirst") : t("rule.sendTestConfirm")
        }
        description={
          confirm?.write && confirmStep
            ? `${t(`rule.effect.${confirmStep.type}` as MessageKey)} ${t("rule.runOnceDesc", { addr: live?.current ?? "—" })}${confirm.save ? ` ${t("rule.saveFirstDesc")}` : ""}`
            : confirm?.save ? t("rule.saveFirstDesc") : warnText
        }
        confirmLabel={confirm?.save ? (confirm.write ? t("rule.saveAndRun") : t("rule.saveAndTest")) : confirm?.write ? t("rule.runOnce") : t("rule.sendTest")}
        onConfirm={() => {
          const c = confirm;
          setConfirm(null);
          if (!c) return;
          const step = draft.steps.find((x) => x.$key === c.stepKey);
          if (!step) return;
          if (c.save) void saveThenTest(c.stepKey);
          else void runTest(step, c.version);
        }}
      >
        {confirm?.save && warnText && <p className="text-xs text-kumo-warning">{warnText}</p>}
      </ConfirmDialog>
      <ConfirmDialog
        open={deleting !== null}
        anchor={deleting?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setDeleting(null);
        }}
        title={t("rules.deleteConfirm", { name: saved ? saved.name || saved.id : "" })}
        description={t("rules.deleteConfirmDesc")}
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        confirmLoading={saving}
        onConfirm={() => {
          if (deleting) void remove(deleting.anchor);
        }}
      >
        {!!deleting?.issues?.length && <IssueList issues={deleting.issues} />}
      </ConfirmDialog>
    </div>
  );
}

function StepRow({
  step: a,
  canMove,
  first,
  last,
  expanded,
  issues,
  test,
  blocked,
  onEnabled,
  onToggle,
  onMove,
  onDelete,
  onTest,
  children,
}: {
  step: Step;
  /** More than one step in this stage: the order can change. */
  canMove: boolean;
  first: boolean;
  last: boolean;
  expanded: boolean;
  issues: Map<string, string[]>;
  test: Test | undefined;
  /** Why the step cannot be tested now (`err.*` code). */
  blocked: string | null;
  onEnabled: (on: boolean) => void;
  onToggle: () => void;
  onMove: (dir: -1 | 1) => void;
  onDelete: () => void;
  onTest: (anchor: HTMLElement) => void;
  children: ReactNode;
}) {
  const { config, lang, t } = useApp();
  const policy = usePolicySummary()(a);
  const name = stepLabel(a, config, lang);
  const meta: string[] = [];
  if (a.type === "notify") {
    meta.push(a.channel ? channelNames(config, [a.channel]) : t("rule.notifyDefault", { names: channelNames(config, config?.notify.channels ?? []) || "—" }));
    if (a.title || a.body) meta.push(t("rule.notifyCustom"));
  } else if (a.type === "app") {
    const app = config?.apps.find((x) => x.id === a.app);
    if (app && (app.name || app.id) !== translateOr(lang, "apps.type", app.type)) meta.push(translateOr(lang, "apps.type", app.type));
  } else if (isCustom(a)) {
    if (a.name) meta.push(translateOr(lang, "step.type", a.type));
  }
  if (policy) meta.push(policy);
  const writes = WRITES.has(a.type);
  const reasonKey = blocked ? `err.${blocked}` : "";
  return (
    <li className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-[min(100%,14rem)] flex-1 items-center gap-3">
          <Switch
            aria-label={t("rule.stepEnabled", { name })}
            checked={a.enabled}
            disabled={a.review}
            onCheckedChange={onEnabled}
          />
          <div className="grid min-w-0 gap-0.5">
            <span className="flex flex-wrap items-center gap-2">
              <span data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">{name}</span>
              {a.review && <Badge variant="warning">{t("step.review.badge")}</Badge>}
              {issues.size > 0 && <Badge variant="error">{t("rule.stepHasIssues")}</Badge>}
            </span>
            {meta.length > 0 && (
              <span className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-kumo-subtle">
                {meta.map((m, i) => (
                  <span key={i} data-raw-value="true" className="min-w-0 break-words">{m}</span>
                ))}
              </span>
            )}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {canMove && (
            <>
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
            </>
          )}
          <Button
            size="sm"
            variant="secondary"
            loading={test?.running}
            disabled={test?.running || blocked !== null}
            onClick={(e) => onTest(e.currentTarget)}
          >
            {writes ? t("rule.runOnce") : t("rule.sendTest")}
          </Button>
          <Button size="sm" variant="secondary" aria-expanded={expanded} onClick={onToggle}>
            {expanded ? t("common.collapse") : t("common.edit")}
          </Button>
          <Button size="sm" variant="secondary" onClick={onDelete}>
            {t("common.delete")}
          </Button>
        </div>
      </div>
      {blocked && expanded && hasKey(reasonKey) && (
        <p className="text-xs text-kumo-subtle">{t("rule.testBlocked", { reason: t(reasonKey as MessageKey) })}</p>
      )}
      {test && !test.running && (test.result || test.error) && (
        <div className="grid gap-1 rounded-lg border border-kumo-line bg-kumo-recessed px-3 py-2 text-sm">
          {test.result ? (
            <>
              <span className="flex flex-wrap items-center gap-2">
                <span className="font-medium text-kumo-strong">{t("rule.testResult")}</span>
                <StatusBadge status={test.result.status} />
                {test.result.timed === true && (
                  <span className="text-xs text-kumo-subtle">
                    {t("events.timed", { n: test.result.attempts, ms: test.result.ms })}
                  </span>
                )}
              </span>
              <StepReason step={test.result} />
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

/** "添加步骤": app connections, Gist and one custom entry. A popover of
 * buttons, not a Kumo DropdownMenu, which would add about 40 KB of menu code.
 * Notifications are added in their own section. */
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
        className="flex w-full cursor-pointer flex-wrap items-baseline gap-x-2 rounded-md px-2 py-1.5 text-start text-sm text-kumo-default hover:bg-kumo-tint focus-visible:bg-kumo-tint focus-visible:outline-none"
        onClick={onClick}
      >
        {label}
      </button>
    </li>
  );
  return (
    <Popover.Root modal={false} open={open} onOpenChange={setOpen}>
      <Popover.Trigger
        render={(props) => (
          <Button {...props} variant="secondary">
            {t("rule.addStep")}
          </Button>
        )}
      />
      <Popover.Content
        container={overlays}
        positionMethod="fixed"
        side="bottom"
        align="end"
        className="z-50 w-72 max-w-[calc(100vw-2rem)] p-2"
      >
        <div className="grid gap-2">
          {apps.length > 0 && (
            <div className="grid gap-0.5">
              <span className="px-2 text-xs text-kumo-subtle">{t("rule.addStep.apps")}</span>
              <ul className="grid">
                {apps.map((app) => {
                  const stage = appStage(app.type);
                  const type = translateOr(lang, "apps.type", app.type);
                  return item(
                    app.$key ?? app.id,
                    <>
                      <span data-raw-value="true">{app.name || app.id}</span>
                      <span className="text-xs text-kumo-subtle">
                        {(app.name || app.id) !== type ? `${type} · ` : ""}
                        {t(`stage.${stage}`)}
                      </span>
                    </>,
                    () => add({ ...newStep("app", stage, taken, app.id), id: uniqueId(app.id, taken, "app") }),
                  );
                })}
              </ul>
            </div>
          )}
          <ul className="grid">
            {item("gist", t("step.type.gist"), () => add(newStep("gist", "publish", taken)))}
            {item("custom", t("rule.addStep.custom"), () => add(newStep("http", "publish", taken)))}
          </ul>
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

/** The title of a part of a card, with one line on what it is for. */
function PartTitle({ id, title, desc }: { id?: string; title: string; desc?: string }) {
  return (
    <div className="grid min-w-0 gap-0.5">
      <h3 id={id} className="text-sm font-medium text-kumo-strong">{title}</h3>
      {desc && <p id={id && `${id}-desc`} className="text-xs text-kumo-subtle">{desc}</p>}
    </div>
  );
}

/** Where connections from the internet go: a sentence for each way, then the device. */
function ForwardField({
  dnat,
  issues,
  onChange,
}: {
  dnat: Dnat;
  issues: Map<string, string[]>;
  onChange: (d: Dnat) => void;
}) {
  const { t } = useApp();
  const id = useId();
  const modeErr = useIssueTexts(fieldIssues(issues, "dnat.mode"));
  const hostErr = useIssueTexts(fieldIssues(issues, "dnat.host"));
  const portErr = useIssueTexts(fieldIssues(issues, "dnat.port"));
  return (
    <div className="grid gap-3 border-t border-kumo-line pt-4">
      <PartTitle id={id} title={t("rule.dnat")} desc={t("rule.dnatDesc")} />
      {/* Native radio buttons: Kumo's would add their own code to the bundle. */}
      <div
        role="radiogroup"
        aria-labelledby={id}
        className="overflow-hidden rounded-lg border border-kumo-line"
        {...describedBy(id, true, modeErr)}
      >
        {(["fixed", "follow", "none"] as const).map((mode) => (
          <label
            key={mode}
            className="flex cursor-pointer items-start gap-3 border-b border-kumo-line p-3 last:border-b-0 has-checked:bg-kumo-tint"
          >
            <input
              type="radio"
              name={id}
              className={`mt-0.5 size-4 shrink-0 cursor-pointer appearance-none rounded-full border border-kumo-hairline bg-kumo-base checked:border-4 checked:border-kumo-contrast focus-visible:ring-2 focus-visible:ring-kumo-brand focus-visible:outline-none ${CHECKBOX_RING}`}
              checked={dnat.mode === mode}
              aria-labelledby={`${id}-${mode}`}
              aria-describedby={`${id}-${mode}-desc`}
              // A box that goes away takes an unfinished number with it.
              onChange={() => onChange({ ...dnat, mode, port: dnat.port || 0 })}
            />
            <span className="grid min-w-0 gap-0.5">
              <span id={`${id}-${mode}`} className="text-sm font-medium text-kumo-strong">{t(`dnat.mode.${mode}`)}</span>
              <span id={`${id}-${mode}-desc`} className="text-xs text-kumo-subtle">{t(`rule.dnat.${mode}Desc`)}</span>
            </span>
          </label>
        ))}
      </div>
      {modeErr.length > 0 && <p id={`${id}-err`} role="alert" className="text-xs text-kumo-danger">{modeErr.join(" ")}</p>}
      {dnat.mode !== "none" && (
        <div className="grid gap-4 @lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
          <HostPicker label={t("rule.dnatHost")} value={dnat.host} errors={hostErr} onChange={(host) => onChange({ ...dnat, host })} />
          {dnat.mode === "fixed" ? (
            <PortField value={dnat.port} errors={portErr} onChange={(port) => onChange({ ...dnat, port })} />
          ) : (
            <Field label={t("rule.dnatPort")}>
              <span className="flex h-9 items-center text-sm text-kumo-subtle">{t("rule.dnatPortFollow")}</span>
            </Field>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * The port on the device. A new rule starts without one, so an empty box is
 * no mistake yet: it reaches the draft as 0, which the save refuses.
 */
function PortField({ value, errors, onChange }: { value: number; errors: string[]; onChange: (port: number) => void }) {
  const { t } = useApp();
  const read = (text: string) => (text.trim() === "" ? 0 : (parseWhole(text, 1, 65535) ?? Number.NaN));
  const [text, setText] = useState(String(value || ""));
  // A reload, or the forwarding an app needs, brings another port.
  useEffect(() => {
    setText((prev) => (Number.isNaN(value) || read(prev) === value ? prev : String(value || "")));
  }, [value]);
  return (
    <TextField
      label={t("rule.dnatPort")}
      value={text}
      inputMode="numeric"
      errors={[...(Number.isNaN(read(text)) ? [t("field.wholeRange", { min: 1, max: 65535 })] : []), ...errors]}
      description={t("rule.dnatPortDesc")}
      onChange={(next) => {
        setText(next);
        onChange(read(next));
      }}
    />
  );
}

/** The failure branch: where problem alerts for this rule go. */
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
  const kinds = (["failure", "down", "up"] as const).filter((k) => config?.notify[k]);
  const toggle = (id: string, on: boolean) =>
    onChange({ ...alerts, channels: on ? [...alerts.channels.filter((c) => c !== id), id] : alerts.channels.filter((c) => c !== id) });
  return (
    <div className="grid content-start gap-3">
      <SelectField<AlertMode>
        label={t("rule.alerts")}
        value={alerts.mode}
        items={{ global: t("rule.alerts.global"), custom: t("rule.alerts.custom"), off: t("rule.alerts.off") }}
        errors={modeErr}
        onChange={(mode) =>
          onChange({ mode, channels: mode === "custom" && alerts.channels.length === 0 ? [...defaults] : alerts.channels })
        }
      />
      {alerts.mode === "global" && (
        <p className="text-sm text-kumo-default">
          {defaults.length > 0 ? t("rule.alerts.globalDesc", { names: channelNames(config, defaults) }) : t("rule.alerts.globalNone")}
        </p>
      )}
      {/* Which system notifications exist at all is a global setting. */}
      {alerts.mode !== "off" && config && (
        <p className="text-xs text-kumo-subtle">
          {kinds.length > 0
            ? t("rule.alerts.kinds", { kinds: kinds.map((k) => t(`notify.event.${k}`)).join(" · ") })
            : t("rule.alerts.kindsNone")}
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

