// Editor for one rule: fields, actions, events. Saving submits the whole
// config with this rule replaced (ui-rpc.md `save`).
import { useEffect, useMemo, useState } from "react";
import { ArrowDownIcon } from "@phosphor-icons/react/dist/csr/ArrowDown";
import { ArrowLeftIcon } from "@phosphor-icons/react/dist/csr/ArrowLeft";
import { ArrowUpIcon } from "@phosphor-icons/react/dist/csr/ArrowUp";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Select } from "@cloudflare/kumo/components/select";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp } from "../../app/context";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { EventItem, RestartHint, StatusBadge } from "../../components/Bits";
import {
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
  actionSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  newAction,
  slugify,
  uniqueId,
} from "../../core/config";
import { translateOr } from "../../i18n";
import type { Action, ActionResult, ActionType, DnatMode, EventRecord, Issue, Proto, Rule } from "../../core/types";
import { ACTION_FIELDS, ActionEditor } from "./ActionEditor";

const RULE_FIELDS =
  /^(id|name|note|notify|local_port|interface|stun_servers(\.\d+)?|keepalive_hosts(\.\d+)?|keepalive_interval|probe_interval|timeout|retry_interval|dnat\.(mode|host|port))$/;
const ADVANCED_FIELDS = /^(id|keepalive_interval|probe_interval|timeout|retry_interval)$/;
const ACTION_TYPES: ActionType[] = ["app", "notify", "http", "gist", "ssh", "script"];

/** Does the rule editor show this issue (path relative to `rules.<i>`)? */
export function ruleClaims(rest: string): boolean {
  if (RULE_FIELDS.test(rest)) return true;
  const m = /^actions\.\d+\.(.+)$/.exec(rest);
  return m !== null && ACTION_FIELDS.test(m[1]);
}

type Confirm = { kind: "saveTest"; actionId: string; anchor: HTMLElement } | null;

export function RuleEditor({ initial, onClose }: { initial: Rule; onClose: () => void }) {
  const { config, savedSecrets, saveConfig, call, notify, lang, t, tError } = useApp();
  const [draft, setDraft] = useState<Rule>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [open, setOpen] = useState<Set<string>>(() => new Set());
  const [customServers, setCustomServers] = useState(initial.stun_servers.length > 0);
  const [customHosts, setCustomHosts] = useState(initial.keepalive_hosts.length > 0);
  const [addType, setAddType] = useState<ActionType>("notify");
  const [advanced, setAdvanced] = useState(false);
  const [tests, setTests] = useState<Record<string, { running: boolean; result?: ActionResult; error?: string }>>({});
  const [confirm, setConfirm] = useState<Confirm>(null);
  const [resyncId, setResyncId] = useState<string | null>(null);

  // The saved copy of this rule, matched by its loaded ID.
  const savedIndex = config?.rules.findIndex((r) => draft.$orig !== undefined && r.id === draft.$orig) ?? -1;
  const saved = savedIndex >= 0 ? config!.rules[savedIndex] : null;
  const index = savedIndex >= 0 ? savedIndex : (config?.rules.length ?? 0);
  const dirty = saved === null || differs(draft, saved) || clear.size > 0;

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
  const setAction = (i: number, a: Action) =>
    setDraft((d) => ({ ...d, actions: d.actions.map((x, j) => (j === i ? a : x)) }));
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
        // Open every action that has an issue.
        const bad = new Set(open);
        for (const i of out.issues) {
          const m = new RegExp(`^rules\\.${index}\\.actions\\.(\\d+)\\.`).exec(i.path);
          const a = m ? draft.actions[Number(m[1])] : undefined;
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

  async function runTest(actionId: string, timeout: number) {
    setTests((s) => ({ ...s, [actionId]: { running: true } }));
    try {
      const result = await call<ActionResult>("test_action", { rule: draft.id, action: actionId }, {
        async: true,
        timeoutMs: (timeout + 60) * 1000,
      });
      setTests((s) => ({ ...s, [actionId]: { running: false, result } }));
    } catch (e) {
      setTests((s) => ({ ...s, [actionId]: { running: false, error: tError(e) } }));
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
  const notifyErr = useIssueTexts(err("notify"));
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
          <SelectField<"inherit" | "off">
            label={t("rule.notify")}
            value={draft.notify ? "inherit" : "off"}
            items={{ inherit: t("rule.notify.inherit"), off: t("rule.notify.off") }}
            errors={notifyErr}
            description={t("rule.notifyDesc")}
            onChange={(v) => set({ notify: v === "inherit" })}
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
        title={t("rule.actions")}
        description={t("rule.actionsDesc")}
        action={
          <div className="flex flex-wrap items-center gap-2">
            <ActionTypeSelect value={addType} onChange={setAddType} />
            <Button
              size="sm"
              variant="secondary"
              onClick={() => {
                const ref = addType === "app" ? config?.apps[0]?.id : config?.channels[0]?.id;
                const a = newAction(addType, draft.actions.map((x) => x.id), ref ?? "");
                set({ actions: [...draft.actions, a] });
                setOpen((o) => new Set([...o, a.$key!]));
              }}
            >
              {t("rule.addAction")}
            </Button>
          </div>
        }
      >
        {draft.actions.length === 0 ? (
          <p className="text-sm text-kumo-subtle">{t("rule.noActions")}</p>
        ) : (
          <ol className="grid gap-3">
            {draft.actions.map((a, i) => {
              const key = a.$key ?? String(i);
              const expanded = open.has(key);
              const actionIssues = issuesUnder(issues, `rules.${index}.actions.${i}`);
              const hasIssues = actionIssues.size > 0;
              const test = tests[a.id];
              const savedAction = saved?.actions.find((x) => x.id === a.id);
              const canTest = !!savedAction;
              return (
                <li key={key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-3">
                      <Switch
                        aria-label={t("rule.actionEnabled", { name: a.name || a.id })}
                        checked={a.enabled}
                        disabled={a.review}
                        onCheckedChange={(enabled) => setAction(i, { ...a, enabled })}
                      />
                      <div className="grid min-w-0 gap-0.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span data-raw-value="true" className="truncate font-medium text-kumo-strong">
                            {a.name || a.id}
                          </span>
                          {a.port_sync && <Badge variant="info">{t("action.portSyncBadge")}</Badge>}
                          {a.review && <Badge variant="warning">{t("action.review.badge")}</Badge>}
                          {hasIssues && <Badge variant="error">{t("rule.actionHasIssues")}</Badge>}
                        </span>
                        <span className="text-xs text-kumo-subtle">
                          {translateOr(lang, "action.type", a.type)} · <span data-raw-value="true" className="font-mono">{a.id}</span>
                        </span>
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <Button
                        size="sm"
                        shape="square"
                        variant="ghost"
                        aria-label={t("rule.moveUp", { name: a.name || a.id })}
                        disabled={i === 0}
                        onClick={() => set({ actions: move(draft.actions, i, i - 1) })}
                      >
                        <ArrowUpIcon size={14} aria-hidden />
                      </Button>
                      <Button
                        size="sm"
                        shape="square"
                        variant="ghost"
                        aria-label={t("rule.moveDown", { name: a.name || a.id })}
                        disabled={i === draft.actions.length - 1}
                        onClick={() => set({ actions: move(draft.actions, i, i + 1) })}
                      >
                        <ArrowDownIcon size={14} aria-hidden />
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        loading={test?.running}
                        disabled={test?.running || a.review}
                        onClick={(e) => {
                          if (dirty || !canTest) setConfirm({ kind: "saveTest", actionId: a.id, anchor: e.currentTarget });
                          else void runTest(a.id, a.timeout);
                        }}
                      >
                        {t("rule.test")}
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-expanded={expanded}
                        onClick={() =>
                          setOpen((o) => {
                            const next = new Set(o);
                            if (expanded) next.delete(key);
                            else next.add(key);
                            return next;
                          })
                        }
                      >
                        {expanded ? t("common.collapse") : t("common.edit")}
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => set({ actions: draft.actions.filter((_, j) => j !== i) })}
                      >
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
                  {expanded && (
                    <div className="border-t border-kumo-line pt-4">
                      <ActionEditor
                        action={a}
                        refs={actionSecrets(draft, a)}
                        clear={clear}
                        issues={actionIssues}
                        onChange={(next) => setAction(i, next)}
                        onClear={addClear}
                        onUndoClear={undoClear}
                      />
                    </div>
                  )}
                </li>
              );
            })}
          </ol>
        )}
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
          const action = draft.actions.find((x) => x.id === c.actionId);
          if (await save()) void runTest(c.actionId, action?.timeout ?? 20);
        }}
      />
    </div>
  );
}

function move<T>(list: T[], from: number, to: number): T[] {
  const copy = [...list];
  const [item] = copy.splice(from, 1);
  copy.splice(to, 0, item);
  return copy;
}

function ActionTypeSelect({ value, onChange }: { value: ActionType; onChange: (v: ActionType) => void }) {
  const { lang, overlays, t } = useApp();
  return (
    <Select<ActionType>
      size="sm"
      aria-label={t("rule.actionType")}
      items={Object.fromEntries(ACTION_TYPES.map((a) => [a, translateOr(lang, "action.type", a)])) as Record<ActionType, string>}
      value={value}
      modal={false}
      container={overlays}
      onValueChange={(v) => {
        if (v) onChange(v);
      }}
    />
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

