// Global notifications (ui-rpc.md §8 `notify`, PLAN §4.7): which channels,
// which events, the outage delay and one title/body template per event.
import { useMemo, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { useApp } from "../app/context";
import { Ago } from "../components/Bits";
import { CHECKBOX_RING } from "../components/checkbox";
import {
  Field,
  IssueList,
  NumberField,
  SwitchRow,
  TemplateHelp,
  TextAreaField,
  TextField,
  useIssueTexts,
} from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { differs, fieldIssues, issuesUnder } from "../core/config";
import { NOTIFY_EVENTS, type Issue, type Notify, type NotifyEvent } from "../core/types";

const NOTIFY_FIELDS = /^(channels(\.\d+)?|update|failure|down|up|down_after|templates\.(update|failure|down|up)\.(title|body))$/;

/** `notify` with channel `from` renamed to `to`, or dropped when `to` is null. */
export function renameChannel(notify: Notify, from: string, to: string | null): Notify {
  if (from === to || !notify.channels.includes(from)) return notify;
  const channels = notify.channels.flatMap((c) => (c === from ? (to === null ? [] : [to]) : [c]));
  return { ...notify, channels };
}

export function NotifyCard() {
  const { config, data, status, saveConfig, notify: toast, t } = useApp();
  // null: no edits, show the saved settings.
  const [draft, setDraft] = useState<Notify | null>(null);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [event, setEvent] = useState<NotifyEvent>("update");

  const saved = config?.notify;
  const cur = draft ?? saved;
  const dirty = draft !== null && saved !== undefined && differs(draft, saved);
  const map = useMemo(() => issuesUnder(issues, "notify"), [issues]);
  const err = (f: string) => fieldIssues(map, f);
  const chErr = useIssueTexts(err("channels"));
  const delayErr = useIssueTexts(err("down_after"));
  const titleErr = useIssueTexts(err(`templates.${event}.title`));
  const bodyErr = useIssueTexts(err(`templates.${event}.body`));

  if (!config || !cur) return null;
  const others = issues.filter((i) => !(i.path.startsWith("notify.") && NOTIFY_FIELDS.test(i.path.slice(7))));
  const set = (patch: Partial<Notify>) => setDraft({ ...cur, ...patch });
  const tpl = cur.templates[event];
  const builtin = data?.defaults.templates[event];
  const setTpl = (patch: Partial<Notify["templates"][NotifyEvent]>) =>
    set({ templates: { ...cur.templates, [event]: { ...tpl, ...patch } } });
  const toggleChannel = (id: string, on: boolean) =>
    set({ channels: on ? [...cur.channels.filter((c) => c !== id), id] : cur.channels.filter((c) => c !== id) });
  const last = status?.notify;
  const now = status?.now ?? Math.floor(Date.now() / 1000);

  async function save() {
    if (!config || !draft) return;
    setSaving(true);
    const out = await saveConfig({ ...config, notify: draft }, []);
    setSaving(false);
    if (!out) return;
    if (!out.saved) {
      setIssues(out.issues);
      toast({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
      return;
    }
    setIssues([]);
    setDraft(null);
  }

  return (
    <SectionCard
      title={t("notify.title")}
      description={t("notify.desc")}
      action={dirty ? <Badge variant="warning">{t("common.unsaved")}</Badge> : undefined}
    >
      <Field label={t("notify.channels")} errors={chErr} description={t("notify.channelsDesc")}>
        {config.channels.length === 0 ? (
          <span className="text-sm text-kumo-subtle">{t("notify.noChannels")}</span>
        ) : (
          <div className="flex flex-wrap gap-x-5 gap-y-2">
            {config.channels.map((ch) => (
              <Checkbox
                key={ch.$key}
                className={CHECKBOX_RING}
                label={<span data-raw-value="true">{ch.name || ch.id}</span>}
                checked={cur.channels.includes(ch.id)}
                onCheckedChange={(on) => toggleChannel(ch.id, on === true)}
              />
            ))}
          </div>
        )}
      </Field>
      {cur.channels.length === 0 && <Banner variant="secondary" size="sm" title={t("notify.off")} />}

      <div className="grid gap-3 rounded-lg border border-kumo-line p-3">
        {NOTIFY_EVENTS.map((ev) => (
          <SwitchRow
            key={ev}
            label={t(`notify.event.${ev}`)}
            description={t(`notify.event.${ev}Desc`)}
            checked={cur[ev]}
            onChange={(on) => set({ [ev]: on })}
          />
        ))}
      </div>

      <NumberField
        label={t("notify.downAfter")}
        className="@md:w-72"
        value={Math.round(cur.down_after / 60)}
        errors={delayErr}
        description={t("notify.downAfterDesc")}
        onChange={(min) => set({ down_after: min * 60 })}
      />

      <div className="grid gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="grid min-w-0 gap-0.5">
            <span className="text-sm font-medium text-kumo-strong">{t("notify.templates")}</span>
            <span className="text-xs text-kumo-subtle">{t("notify.templatesDesc")}</span>
          </div>
          <Button
            size="sm"
            variant="secondary"
            disabled={!tpl.title && !tpl.body}
            onClick={() => setTpl({ title: "", body: "" })}
          >
            {t("notify.restore")}
          </Button>
        </div>
        <Tabs
          variant="segmented"
          tabs={NOTIFY_EVENTS.map((ev) => ({ value: ev, label: t(`notify.event.${ev}`) }))}
          value={event}
          onValueChange={(v) => setEvent(v as NotifyEvent)}
        />
        <TextField
          label={t("notify.tplTitle")}
          value={tpl.title}
          errors={titleErr}
          mono
          placeholder={builtin?.title}
          onChange={(title) => setTpl({ title })}
        />
        <TextAreaField
          label={t("notify.tplBody")}
          value={tpl.body}
          errors={bodyErr}
          rows={6}
          placeholder={builtin?.body}
          onChange={(body) => setTpl({ body })}
        />
        <div className="grid gap-0.5 text-xs text-kumo-subtle">
          <TemplateHelp ctx="notify" />
          <span>{t("notify.tplEmptyLine")}</span>
          <span>{t("notify.tplWebhook")}</span>
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 ? (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={others} />
            </>
          ) : last ? (
            <span className="flex flex-wrap items-center gap-2 text-xs text-kumo-subtle">
              <span>{t("notify.last")}</span>
              <Badge variant={last.ok ? "success" : "error"}>{last.ok ? t("result.ok") : t("result.failed")}</Badge>
              <Ago secs={last.time} now={now} />
              {last.message && <span data-raw-value="true">{last.message}</span>}
            </span>
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {dirty && (
            <Button
              variant="secondary"
              onClick={() => {
                setDraft(null);
                setIssues([]);
              }}
            >
              {t("common.reset")}
            </Button>
          )}
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>
    </SectionCard>
  );
}
