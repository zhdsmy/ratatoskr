// Notification channels (config.rs `Channel`): Bark, Telegram, webhook.
// A channel is tested through a notify action's Test button on the Rules tab.
import { useEffect, useMemo, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Button } from "@cloudflare/kumo/components/button";
import { Empty } from "@cloudflare/kumo/components/empty";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp } from "../app/context";
import { ConfirmDialog } from "../components/ConfirmDialog";
import {
  IssueList,
  SecretField,
  SelectField,
  TemplateHelp,
  TextAreaField,
  TextField,
  useIssueTexts,
} from "../components/Fields";
import { HeadersEditor } from "../components/HeadersEditor";
import { SectionCard } from "../components/SectionCard";
import {
  channelSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  newChannel,
  secretState,
  slugify,
  uniqueId,
} from "../core/config";
import { translateOr } from "../i18n";
import type { Channel, ChannelType, Issue } from "../core/types";
import { METHODS } from "./rules/ActionEditor";

const CHANNEL_TYPES: ChannelType[] = ["bark", "telegram", "webhook"];
const CHANNEL_FIELDS =
  /^(id|name|server|key|group|sound|level|api|token|chat_id|url|method|body|headers\.\d+\.(name|value))$/;

function ChannelEditor({
  initial,
  index,
  onDone,
}: {
  initial: Channel;
  /** Position in `config.channels`; the length for a new channel. */
  index: number;
  onDone: () => void;
}) {
  const { config, savedSecrets, saveConfig, t } = useApp();
  const [draft, setDraft] = useState<Channel>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const isNew = initial.$orig === undefined;
  const dirty = isNew || differs(draft, initial) || clear.size > 0;

  const map = useMemo(() => issuesUnder(issues, `channels.${index}`), [issues, index]);
  const others = issues.filter((i) => {
    const head = `channels.${index}.`;
    return !(i.path.startsWith(head) && CHANNEL_FIELDS.test(i.path.slice(head.length)));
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
    api: useIssueTexts(err("api")),
    token: useIssueTexts(err("token")),
    chat_id: useIssueTexts(err("chat_id")),
    url: useIssueTexts(err("url")),
    method: useIssueTexts(err("method")),
    body: useIssueTexts(err("body")),
  };

  async function save() {
    if (!config) return;
    setSaving(true);
    const channels = [...config.channels];
    if (isNew) channels.push(draft);
    else channels[index] = draft;
    const out = await saveConfig({ ...config, channels }, clearList(clear, savedSecrets));
    setSaving(false);
    if (out && !out.saved) setIssues(out.issues);
    if (out?.saved) onDone();
  }

  return (
    <div className="grid gap-4 border-t border-kumo-line pt-4">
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
        <div className="grid gap-4 @md:grid-cols-2">
          <TextField
            label={t("channel.bark.server")}
            value={draft.server}
            errors={e.server}
            mono
            inputMode="url"
            onChange={(server) => set({ server })}
          />
          <SecretField
            label={t("channel.bark.key")}
            value={draft.key}
            state={secret("key")}
            errors={e.key}
            onChange={(key) => set({ key })}
            onClear={() => clearField("key")}
            onUndoClear={() => undoField("key")}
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
        </div>
      )}

      {draft.type === "telegram" && (
        <div className="grid gap-4 @md:grid-cols-2">
          <SecretField
            label={t("channel.telegram.token")}
            value={draft.token}
            state={secret("token")}
            errors={e.token}
            onChange={(token) => set({ token })}
            onClear={() => clearField("token")}
            onUndoClear={() => undoField("token")}
          />
          <TextField
            label={t("channel.telegram.chatId")}
            value={draft.chat_id}
            errors={e.chat_id}
            mono
            onChange={(chat_id) => set({ chat_id: chat_id.trim() })}
          />
          <TextField
            label={t("channel.telegram.api")}
            value={draft.api}
            errors={e.api}
            mono
            inputMode="url"
            description={t("channel.telegram.apiDesc")}
            onChange={(api) => set({ api })}
          />
        </div>
      )}

      {draft.type === "webhook" && (
        <div className="grid gap-4">
          <div className="grid gap-4 @md:grid-cols-[8rem_minmax(0,1fr)]">
            <SelectField
              label={t("action.http.method")}
              value={draft.method}
              errors={e.method}
              items={Object.fromEntries(METHODS.map((m) => [m, m]))}
              onChange={(method) => set({ method })}
            />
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
          </div>
          <HeadersEditor
            headers={draft.headers}
            refs={refs}
            clear={clear}
            issues={map}
            onChange={(headers) => set({ headers })}
            onClear={(path) => setClear((c) => new Set([...c, path]))}
            onUndoClear={undoClear}
          />
          <TextAreaField
            label={t("channel.webhook.body")}
            value={draft.body}
            errors={e.body}
            rows={4}
            placeholder={t("channel.webhook.bodyPlaceholder")}
            description={<TemplateHelp ctx="notify" />}
            onChange={(body) => set({ body })}
          />
        </div>
      )}

      <p className="text-xs text-kumo-subtle">{t("channel.testHint")}</p>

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
          <Button variant="secondary" onClick={onDone}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>
    </div>
  );
}

export function ChannelsPage() {
  const { config, lang, overlays, saveConfig, t } = useApp();
  // `origId` is null for a channel that is not saved yet.
  const [open, setOpen] = useState<{ key: string; origId: string | null; draft: Channel } | null>(null);
  const [addType, setAddType] = useState<ChannelType>("bark");
  const [deleteTarget, setDeleteTarget] = useState<{ ch: Channel; anchor: HTMLElement } | null>(null);

  // A reload replaces the config; drop an editor whose channel is gone.
  useEffect(() => {
    if (open && open.origId !== null && !config?.channels.some((c) => c.id === open.origId)) setOpen(null);
  }, [config, open]);

  if (!config) return null;
  const usage = (id: string) =>
    config.rules.flatMap((r) => r.actions.filter((a) => a.type === "notify" && a.channel === id).map(() => r.id)).length;

  const rows = [...config.channels];
  const newDraft = open && open.origId === null ? open : null;

  function summary(ch: Channel): string {
    switch (ch.type) {
      case "bark":
        return ch.server;
      case "telegram":
        return ch.chat_id ? `chat ${ch.chat_id}` : "";
      case "webhook":
        return ch.method;
    }
  }

  return (
    <div className="grid gap-4">
      <SectionCard
        title={t("channels.title")}
        description={t("channels.desc")}
        action={
          <div className="flex flex-wrap items-center gap-2">
            <Select<ChannelType>
              size="sm"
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
              size="sm"
              variant="secondary"
              disabled={newDraft !== null}
              onClick={() => {
                const draft = newChannel(addType, config.channels.map((c) => c.id));
                setOpen({ key: draft.$key!, origId: null, draft });
              }}
            >
              {t("channels.add")}
            </Button>
          </div>
        }
      >
        {rows.length === 0 && !newDraft ? (
          <Empty size="sm" title={t("channels.empty")} description={t("channels.emptyDesc")} />
        ) : (
          <ul className="grid gap-3">
            {rows.map((ch, i) => {
              const expanded = open !== null && open.origId === ch.id;
              const used = usage(ch.id);
              return (
                <li key={ch.$key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="grid min-w-0 gap-0.5">
                      <span className="flex flex-wrap items-center gap-2">
                        <span data-raw-value="true" className="truncate font-medium text-kumo-strong">
                          {ch.name || ch.id}
                        </span>
                        <Badge variant="outline" className="border-kumo-line">
                          {translateOr(lang, "channel.type", ch.type)}
                        </Badge>
                      </span>
                      <span className="text-xs text-kumo-subtle">
                        <span data-raw-value="true" className="font-mono">{ch.id}</span>
                        {summary(ch) && (
                          <>
                            {" · "}
                            <span data-raw-value="true">{summary(ch)}</span>
                          </>
                        )}
                        {" · "}
                        {t("channels.usedBy", { n: used })}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-expanded={expanded}
                        onClick={() => setOpen(expanded ? null : { key: ch.$key!, origId: ch.id, draft: ch })}
                      >
                        {expanded ? t("common.collapse") : t("common.edit")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={(e) => setDeleteTarget({ ch, anchor: e.currentTarget })}>
                        {t("common.delete")}
                      </Button>
                    </div>
                  </div>
                  {expanded && open && (
                    <ChannelEditor key={open.key} initial={open.draft} index={i} onDone={() => setOpen(null)} />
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
                <ChannelEditor key={newDraft.key} initial={newDraft.draft} index={config.channels.length} onDone={() => setOpen(null)} />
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
        description={
          deleteTarget && usage(deleteTarget.ch.id) > 0
            ? t("channels.deleteUsed", { n: usage(deleteTarget.ch.id) })
            : t("channels.deleteConfirmDesc")
        }
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        onConfirm={() => {
          const target = deleteTarget;
          setDeleteTarget(null);
          if (target) void saveConfig({ ...config, channels: config.channels.filter((c) => c.$key !== target.ch.$key) }, []);
        }}
      />
    </div>
  );
}
