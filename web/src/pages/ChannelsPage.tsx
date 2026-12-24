// The Notifications tab: the channels messages go through (config.rs
// `Channel`: Bark, Telegram, webhook), each with a Send test, and below them
// when problem alerts are sent (`notify`).
import { useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Button } from "@cloudflare/kumo/components/button";
import { EmptyState } from "../components/Bits";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp } from "../app/context";
import { Advanced } from "../components/Advanced";
import { ConfirmDialog } from "../components/ConfirmDialog";
import {
  IssueList,
  SecretField,
  SelectField,
  TemplateHelp,
  TextAreaField,
  TextField,
  useErrorFocus,
  useIssueTexts,
} from "../components/Fields";
import { HeadersEditor } from "../components/HeadersEditor";
import { SectionCard } from "../components/SectionCard";
import { NotifyCard } from "./NotifyCard";
import {
  channelImpact,
  channelNames,
  channelRefs,
  channelSecrets,
  clearList,
  differs,
  stripMeta,
  fieldIssues,
  issuesUnder,
  newChannel,
  renameChannel,
  secretState,
  slugify,
  uniqueId,
  unmarkedWebhook,
} from "../core/config";
import { translateOr } from "../i18n";
import type { Channel, ChannelTestReply, ChannelType, Config, Issue, LoadData } from "../core/types";
import { METHODS } from "./rules/StepEditor";

const CHANNEL_TYPES: ChannelType[] = ["bark", "telegram", "webhook"];
/** The name and what a channel cannot do without. */
const MAIN_FIELDS = /^(name|key|token|chat_id|url)$/;
/** The rest, in the folded advanced settings. */
const FOLDED_FIELDS = /^(id|server|group|sound|level|copy|icon|api|method|body|headers\.\d+\.(name|value))$/;

/** A test of one saved channel: its request and the channel as saved then, in that config version. */
export interface ChannelTest {
  seq: number;
  snapshot: string;
  running: boolean;
  message?: string;
  error?: string;
}

const snapshotOf = (ch: Channel | undefined, version: string | undefined) =>
  ch ? `${version ?? ""}|${JSON.stringify(stripMeta(ch))}` : "";

function TestResult({ test }: { test?: ChannelTest }) {
  const { t } = useApp();
  if (!test || test.running || (!test.message && !test.error)) return null;
  return (
    <div className="grid gap-1 rounded-lg border border-kumo-line bg-kumo-recessed px-3 py-2 text-sm">
      {test.message !== undefined ? (
        <span className="flex flex-wrap items-center gap-2">
          <span className="font-medium text-kumo-strong">{t("channel.testResult")}</span>
          <Badge variant="success">{t("channel.testSent")}</Badge>
          <span data-raw-value="true" className="text-xs break-all text-kumo-default">{test.message}</span>
        </span>
      ) : (
        <span role="alert" className="text-kumo-danger">{test.error}</span>
      )}
    </div>
  );
}

function ChannelEditor({
  initial,
  index,
  onDone,
  test,
  onTest,
}: {
  initial: Channel;
  /** Position in `config.channels`; the length for a new channel. */
  index: number;
  onDone: () => void;
  test?: ChannelTest;
  /**
   * Tests the saved channel `id`: with `saved`, right away on the config a
   * save just wrote (the user confirmed it); else as shown, asking first
   * when the channel needs a word of warning (`anchor`).
   */
  onTest: (id: string, anchor: HTMLElement | null, saved?: { data: LoadData; version: string }) => void;
}) {
  const { config, savedSecrets, saveConfig, setDirty, confirmDiscard, t } = useApp();
  const [box, focusError] = useErrorFocus();
  const [draft, setDraft] = useState<Channel>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [testAnchor, setTestAnchor] = useState<HTMLElement | null>(null);
  const isNew = initial.$orig === undefined;
  const dirty = isNew || differs(draft, initial) || clear.size > 0;
  useEffect(() => {
    setDirty("channel", dirty);
    return () => setDirty("channel", false);
  }, [dirty, setDirty]);

  const map = useMemo(() => issuesUnder(issues, `channels.${index}`), [issues, index]);
  const others = issues.filter((i) => {
    const head = `channels.${index}.`;
    const field = i.path.slice(head.length);
    return !(i.path.startsWith(head) && (MAIN_FIELDS.test(field) || FOLDED_FIELDS.test(field)));
  });
  const err = (f: string) => fieldIssues(map, f);
  const refs = channelSecrets(draft);
  const secret = (field: string) => {
    const ref = refs.find((r) => r.field === field);
    return ref ? secretState(ref, savedSecrets, clear) : "empty";
  };
  const set = (patch: Partial<Channel>) => setDraft((d) => ({ ...d, ...patch }) as Channel);
  const clearField = (field: string) => {
    const ref = refs.find((r) => r.field === field);
    if (!ref) return;
    set({ [field]: "" } as Partial<Channel>);
    setClear((c) => new Set([...c, ref.path]));
  };
  const undoClear = (path: string) =>
    setClear((c) => {
      const next = new Set(c);
      next.delete(path);
      return next;
    });
  const undoField = (field: string) => {
    const ref = refs.find((r) => r.field === field);
    if (ref) undoClear(ref.path);
  };
  const taken = (config?.channels ?? []).filter((_, i) => i !== index).map((c) => c.id);

  const nameErr = useIssueTexts(err("name"));
  const idErr = useIssueTexts(err("id"));
  const e = {
    server: useIssueTexts(err("server")),
    key: useIssueTexts(err("key")),
    level: useIssueTexts(err("level")),
    copy: useIssueTexts(err("copy")),
    icon: useIssueTexts(err("icon")),
    api: useIssueTexts(err("api")),
    token: useIssueTexts(err("token")),
    chat_id: useIssueTexts(err("chat_id")),
    url: useIssueTexts(err("url")),
    method: useIssueTexts(err("method")),
    body: useIssueTexts(err("body")),
  };

  /** The config read back after the save and the version the save wrote; null when it did not save or could not read back. */
  async function save(): Promise<{ data: LoadData; version: string } | null> {
    if (!config) return null;
    setSaving(true);
    const channels = [...config.channels];
    if (isNew) channels.push(draft);
    else channels[index] = draft;
    // The first channel becomes the default one: with none, no problem alert would go out.
    const notify = channels.length === 1 && isNew ? { ...config.notify, channels: [draft.id] } : config.notify;
    // Default channels, alerts and notify steps follow a renamed channel.
    const next = isNew ? { ...config, channels, notify } : renameChannel({ ...config, channels }, initial.id, draft.id);
    const out = await saveConfig(next, clearList(clear, savedSecrets), config);
    setSaving(false);
    if (out && !out.saved && !out.reason) {
      setIssues(out.issues);
      focusError();
    }
    if (!out?.saved || !out.data) return null;
    setDirty("channel", false);
    onDone();
    return { data: out.data, version: out.version };
  }

  return (
    <div ref={box} className="grid gap-4 border-t border-kumo-line pt-4">
      {/* Nothing can change while a save is on its way, so the reply never drops new input. */}
      <fieldset disabled={saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
      <div className="grid gap-4 @md:grid-cols-2">
        <TextField
          label={t("channel.name")}
          value={draft.name}
          errors={nameErr}
          description={t("field.nameDesc")}
          onChange={(name) =>
            set(idTouched ? { name } : { name, id: uniqueId(slugify(name), taken, draft.type) })
          }
        />
        {draft.type === "bark" && (
          <SecretField
            label={t("channel.bark.key")}
            value={draft.key}
            state={secret("key")}
            errors={e.key}
            description={t("channel.bark.keyDesc")}
            onChange={(key) => set({ key })}
            onClear={() => clearField("key")}
            onUndoClear={() => undoField("key")}
          />
        )}
        {draft.type === "telegram" && (
          <>
            <SecretField
              label={t("channel.telegram.token")}
              value={draft.token}
              state={secret("token")}
              errors={e.token}
              description={t("channel.telegram.tokenDesc")}
              onChange={(token) => set({ token })}
              onClear={() => clearField("token")}
              onUndoClear={() => undoField("token")}
            />
            <TextField
              label={t("channel.telegram.chatId")}
              value={draft.chat_id}
              errors={e.chat_id}
              mono
              description={t("channel.telegram.chatIdDesc")}
              onChange={(chat_id) => set({ chat_id: chat_id.trim() })}
            />
          </>
        )}
        {draft.type === "webhook" && (
          <SecretField
            label={t("channel.webhook.url")}
            value={draft.url}
            state={secret("url")}
            errors={e.url}
            description={t("channel.webhook.urlDesc")}
            onChange={(url) => set({ url })}
            onClear={() => clearField("url")}
            onUndoClear={() => undoField("url")}
          />
        )}
      </div>

      <Advanced
        title={t("common.advanced")}
        summary={t(draft.type === "webhook" ? "channel.webhook.advancedHint" : "common.advancedHint")}
        forceOpen={[...map.keys()].some((f) => FOLDED_FIELDS.test(f))}
      >
        <div className="grid gap-4 @md:grid-cols-2">
          {draft.type === "bark" && (
            <>
              <TextField
                label={t("channel.bark.server")}
                value={draft.server}
                errors={e.server}
                mono
                inputMode="url"
                description={t("channel.bark.serverDesc")}
                onChange={(server) => set({ server })}
              />
              <SelectField<string>
                label={t("channel.bark.level")}
                value={draft.level || "default"}
                errors={e.level}
                items={{
                  default: t("channel.bark.level.default"),
                  active: t("channel.bark.level.active"),
                  timeSensitive: t("channel.bark.level.timeSensitive"),
                  passive: t("channel.bark.level.passive"),
                  critical: t("channel.bark.level.critical"),
                }}
                onChange={(level) => set({ level: level === "default" ? "" : level })}
              />
              <TextField
                label={t("channel.bark.group")}
                value={draft.group}
                placeholder={t("common.optionalHint")}
                onChange={(group) => set({ group })}
              />
              <TextField
                label={t("channel.bark.sound")}
                value={draft.sound}
                mono
                placeholder={t("common.optionalHint")}
                onChange={(sound) => set({ sound })}
              />
              <TextField
                label={t("channel.bark.icon")}
                value={draft.icon}
                errors={e.icon}
                mono
                inputMode="url"
                placeholder={t("common.optionalHint")}
                description={t("channel.bark.iconDesc")}
                onChange={(icon) => set({ icon: icon.trim() })}
              />
            </>
          )}
          {draft.type === "telegram" && (
            <TextField
              label={t("channel.telegram.api")}
              value={draft.api}
              errors={e.api}
              mono
              inputMode="url"
              description={t("channel.telegram.apiDesc")}
              onChange={(api) => set({ api })}
            />
          )}
          {draft.type === "webhook" && (
            <SelectField
              label={t("step.http.method")}
              value={draft.method}
              errors={e.method}
              items={Object.fromEntries(METHODS.map((m) => [m, m]))}
              onChange={(method) => set({ method })}
            />
          )}
          <TextField
            label={t("channel.id")}
            value={draft.id}
            errors={idErr}
            mono
            description={isNew ? t("field.idDesc") : t("channel.idChangeDesc")}
            onChange={(id) => {
              setIdTouched(true);
              set({ id });
            }}
          />
        </div>
        {draft.type === "bark" && (
          <TextField
            label={t("channel.bark.copy")}
            value={draft.copy}
            errors={e.copy}
            mono
            placeholder={t("channel.bark.copyPlaceholder")}
            description={
              <span className="grid gap-0.5">
                <span>{t("channel.bark.copyDesc")}</span>
                <TemplateHelp ctx="notify" />
              </span>
            }
            onChange={(copy) => set({ copy })}
          />
        )}
        {draft.type === "webhook" && (
          <>
            <TextAreaField
              label={t("channel.webhook.body")}
              value={draft.body}
              errors={e.body}
              rows={4}
              placeholder={t("channel.webhook.bodyPlaceholder")}
              description={
                <span className="grid gap-0.5">
                  <span>{t("channel.webhook.bodyDesc")}</span>
                  <TemplateHelp ctx="notify" />
                </span>
              }
              onChange={(body) => set({ body })}
            />
            <HeadersEditor
              headers={draft.headers}
              refs={refs}
              clear={clear}
              issues={map}
              onChange={(headers) => set({ headers })}
              onClear={(path) => setClear((c) => new Set([...c, path]))}
              onUndoClear={undoClear}
            />
          </>
        )}
      </Advanced>
      </fieldset>

      {!dirty && <TestResult test={test} />}

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 && (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={others} />
            </>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="secondary"
            onClick={() => {
              if (dirty && !isNew && !confirmDiscard(["channel"])) return;
              setDirty("channel", false);
              onDone();
            }}
          >
            {t("common.cancel")}
          </Button>
          <Button
            variant="secondary"
            loading={test?.running}
            disabled={saving || test?.running}
            onClick={(ev) => {
              if (dirty) setTestAnchor(ev.currentTarget);
              else onTest(draft.id, ev.currentTarget);
            }}
          >
            {t("channel.test")}
          </Button>
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>
      <ConfirmDialog
        open={testAnchor !== null}
        anchor={testAnchor}
        onOpenChange={(o) => {
          if (!o) setTestAnchor(null);
        }}
        title={t("rule.saveFirst")}
        description={t("channel.saveFirstDesc")}
        confirmLabel={t("rule.saveAndTest")}
        onConfirm={async () => {
          setTestAnchor(null);
          const id = draft.id;
          const saved = await save();
          if (saved) onTest(id, null, saved);
        }}
      >
        {unmarkedWebhook(draft) && <p className="text-xs text-kumo-warning">{t("channel.webhook.testWarn", { names: draft.name || draft.id })}</p>}
      </ConfirmDialog>
    </div>
  );
}

/** Who uses a channel, and which uses must go before it can be deleted. */
function ImpactList({ config, id }: { config: Config; id: string }) {
  const { t } = useApp();
  const { refs, blocking } = channelImpact(config, id, true);
  if (refs.length === 0) return null;
  return (
    <div className="grid gap-1 text-xs">
      <span className={blocking.length > 0 ? "text-kumo-danger" : "text-kumo-subtle"}>
        {blocking.length > 0 ? t("channels.deleteBlocked", { n: blocking.length }) : t("channels.deleteAffects", { n: refs.length })}
      </span>
      <ul className="grid max-h-40 gap-0.5 overflow-y-auto">
        {refs.map((r, i) => (
          <li key={i} className={blocking.includes(r) ? "text-kumo-danger" : "text-kumo-subtle"}>
            <span data-raw-value="true">{r.ruleName}</span>
            {t("punct.colon")}
            {t(`ref.kind.${r.kind}`)}
            {r.state !== "enabled" && <> · {t(`ref.state.${r.state}`)}</>}
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ChannelsPage() {
  const { config, data, lang, overlays, saveConfig, confirmDiscard, refusedTest, call, t, tError } = useApp();
  const [tests, setTests] = useState<Record<string, ChannelTest>>({});
  const testSeq = useRef(0);
  // `origId` is null for a channel that is not saved yet.
  const [open, setOpen] = useState<{ key: string; origId: string | null; draft: Channel } | null>(null);
  const [addType, setAddType] = useState<ChannelType>("bark");
  const [deleteTarget, setDeleteTarget] = useState<{ ch: Channel; anchor: HTMLElement; issues?: Issue[] } | null>(null);
  const [deleting, setDeleting] = useState(false);
  // A test that waits for the user's word, on the config version shown when asked.
  const [ask, setAsk] = useState<{ id: string; anchor: HTMLElement; version: string } | null>(null);

  // A reload replaces the config; drop an editor whose channel is gone.
  useEffect(() => {
    if (open && open.origId !== null && !config?.channels.some((c) => c.id === open.origId)) setOpen(null);
  }, [config, open]);

  if (!config) return null;

  /** Opens another editor; one with unsaved changes asks first. */
  const switchTo = (next: typeof open) => {
    if (open && !confirmDiscard(["channel"])) return;
    setOpen(next);
  };

  /** Tests saved channel `id` on config `version` only, as `loaded` (a save's read-back) has it, else as shown. */
  async function runTest(id: string, version: string, loaded?: LoadData) {
    const seq = ++testSeq.current;
    const snapshot = snapshotOf((loaded ?? data)?.config.channels.find((c) => c.id === id), version);
    setTests((s) => ({ ...s, [id]: { seq, snapshot, running: true } }));
    const done = (patch: Partial<ChannelTest>) =>
      setTests((s) => (s[id]?.seq === seq ? { ...s, [id]: { ...s[id], ...patch, running: false } } : s));
    try {
      const reply = await call<ChannelTestReply>("test_channel", { channel: id, config_version: version }, { async: true, timeoutMs: 90_000 });
      if (reply.sent) done({ message: reply.message });
      else if (await refusedTest(reply)) done({ error: t("test.conflict") });
    } catch (err) {
      done({ error: tError(err) });
    }
  }

  /** A test as the page shows the channel: a webhook that cannot mark it as a test asks first. */
  const requestTest = (id: string, anchor: HTMLElement | null, saved?: { data: LoadData; version: string }) => {
    const version = data?.config_version ?? "";
    if (saved) void runTest(id, saved.version, saved.data);
    else if (anchor && unmarkedWebhook(config?.channels.find((c) => c.id === id))) setAsk({ id, anchor, version });
    else void runTest(id, version);
  };
  /** The test of channel `id`, only while the channel is still as it was tested. */
  const testOf = (id: string) => {
    const test = tests[id];
    if (!test) return undefined;
    return test.running || test.snapshot === snapshotOf(config.channels.find((c) => c.id === id), data?.config_version) ? test : undefined;
  };

  async function remove(target: { ch: Channel; anchor: HTMLElement }) {
    if (!config) return;
    setDeleting(true);
    const channels = config.channels.filter((c) => c.$key !== target.ch.$key);
    const out = await saveConfig(renameChannel({ ...config, channels }, target.ch.id, null), [], config);
    setDeleting(false);
    if (out && !out.saved && !out.reason) setDeleteTarget({ ...target, issues: out.issues });
    else setDeleteTarget(null);
  }

  const rows = [...config.channels];
  const newDraft = open && open.origId === null ? open : null;

  return (
    <div className="grid gap-4">
      <SectionCard
        title={t("channels.title")}
        description={t("channels.desc")}
        action={
          <div className="flex flex-wrap items-center gap-2">
            <Select<ChannelType>
              aria-label={t("channels.type")}
              items={Object.fromEntries(CHANNEL_TYPES.map((c) => [c, translateOr(lang, "channel.type", c)])) as Record<ChannelType, string>}
              value={addType}
              modal={false}
              container={overlays}
              onValueChange={(v) => {
                if (v) setAddType(v);
              }}
            />
            <Button
              variant="secondary"
              disabled={newDraft !== null}
              onClick={() => {
                const draft = newChannel(addType, config.channels.map((c) => c.id));
                switchTo({ key: draft.$key!, origId: null, draft });
              }}
            >
              {t("channels.add")}
            </Button>
          </div>
        }
      >
        {rows.length === 0 && !newDraft ? (
          <EmptyState title={t("channels.empty")} description={t("channels.emptyDesc")} />
        ) : (
          <ul className="grid gap-3">
            {rows.map((ch, i) => {
              const expanded = open !== null && open.origId === ch.id;
              const used = channelRefs(config, ch.id).length;
              return (
                <li key={ch.$key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="grid min-w-0 gap-0.5">
                      <span className="flex flex-wrap items-center gap-2">
                        <span data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">
                          {ch.name || ch.id}
                        </span>
                        {/* The type only when the name does not already say it. */}
                        {(ch.name || ch.id).toLowerCase() !== translateOr(lang, "channel.type", ch.type).toLowerCase() && (
                          <Badge variant="outline" className="border-kumo-line">
                            {translateOr(lang, "channel.type", ch.type)}
                          </Badge>
                        )}
                      </span>
                      {used > 0 && <span className="text-xs text-kumo-subtle">{t("channels.usedBy", { n: used })}</span>}
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      {!expanded && (
                        <Button
                          size="sm"
                          variant="secondary"
                          loading={testOf(ch.id)?.running}
                          disabled={testOf(ch.id)?.running}
                          onClick={(e) => requestTest(ch.id, e.currentTarget)}
                        >
                          {t("channel.test")}
                        </Button>
                      )}
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-expanded={expanded}
                        onClick={() => (expanded ? switchTo(null) : switchTo({ key: ch.$key!, origId: ch.id, draft: ch }))}
                      >
                        {expanded ? t("common.collapse") : t("common.edit")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={(e) => setDeleteTarget({ ch, anchor: e.currentTarget })}>
                        {t("common.delete")}
                      </Button>
                    </div>
                  </div>
                  {expanded && open ? (
                    <ChannelEditor
                      key={open.key}
                      initial={open.draft}
                      index={i}
                      onDone={() => setOpen(null)}
                      test={testOf(ch.id)}
                      onTest={requestTest}
                    />
                  ) : (
                    <TestResult test={testOf(ch.id)} />
                  )}
                </li>
              );
            })}
            {newDraft && (
              <li className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                <span className="flex flex-wrap items-center gap-2">
                  <span className="font-medium text-kumo-strong">{t("channels.new")}</span>
                  <Badge variant="outline" className="border-kumo-line">
                    {translateOr(lang, "channel.type", newDraft.draft.type)}
                  </Badge>
                </span>
                <ChannelEditor
                  key={newDraft.key}
                  initial={newDraft.draft}
                  index={config.channels.length}
                  onDone={() => setOpen(null)}
                  onTest={requestTest}
                />
              </li>
            )}
          </ul>
        )}
      </SectionCard>
      <ConfirmDialog
        open={deleteTarget !== null}
        anchor={deleteTarget?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setDeleteTarget(null);
        }}
        title={t("channels.deleteConfirm", { name: deleteTarget?.ch.name || deleteTarget?.ch.id || "" })}
        description={t("channels.deleteConfirmDesc")}
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        confirmDisabled={deleteTarget !== null && channelImpact(config, deleteTarget.ch.id, true).blocking.length > 0}
        confirmLoading={deleting}
        onConfirm={() => {
          if (deleteTarget) void remove(deleteTarget);
        }}
      >
        {deleteTarget && <ImpactList config={config} id={deleteTarget.ch.id} />}
        {deleteTarget?.issues && deleteTarget.issues.length > 0 && <IssueList issues={deleteTarget.issues} />}
      </ConfirmDialog>
      <ConfirmDialog
        open={ask !== null}
        anchor={ask?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setAsk(null);
        }}
        title={t("rule.sendTestConfirm")}
        description={t("channel.webhook.testWarn", { names: channelNames(config, ask ? [ask.id] : []) })}
        confirmLabel={t("channel.test")}
        onConfirm={() => {
          const a = ask;
          setAsk(null);
          if (a) void runTest(a.id, a.version);
        }}
      />
      <NotifyCard />
    </div>
  );
}
