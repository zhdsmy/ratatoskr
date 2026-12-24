// When problem alerts are sent (ui-rpc.md §8 `notify`, PLAN §4.7): through
// which channels, for which events and after how long an outage; folded, the
// wording of every notification.
import { useEffect, useMemo, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { useApp } from "../app/context";
import { Advanced } from "../components/Advanced";
import { Ago, DeliveryCode } from "../components/Bits";
import { CHECKBOX_RING } from "../components/checkbox";
import { ConfirmDialog } from "../components/ConfirmDialog";
import {
  Field,
  IssueList,
  NumberField,
  SelectField,
  SwitchRow,
  TemplateHelp,
  TextAreaField,
  TextField,
  useErrorFocus,
  useIssueTexts,
} from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { translateOr } from "../i18n";
import { channelNames, differs, fieldIssues, issuesUnder, receiverChanges, type ReceiverChange } from "../core/config";
import { NOTIFY_EVENTS, type Issue, type Notify, type NotifyEvent } from "../core/types";

const NOTIFY_FIELDS = /^(channels(\.\d+)?|failure|down|up|down_after)$/;
/** Problem alerts that can be turned off; `success` is only the wording of notify steps and recoveries. */
const SWITCHES = ["failure", "down", "up"] as const;

export function NotifyCard() {
  const { config, data, lang, status, saveConfig, notify: toast, t } = useApp();
  // null: no edits, show the saved settings.
  const [draft, setDraft] = useState<Notify | null>(null);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [event, setEvent] = useState<NotifyEvent>("success");
  const { setDirty } = useApp();
  const [box, focusError] = useErrorFocus();
  // The save button while the narrowed receivers are being confirmed.
  const [confirmAt, setConfirmAt] = useState<HTMLElement | null>(null);

  const saved = config?.notify;
  const cur = draft ?? saved;
  const dirty = draft !== null && saved !== undefined && differs(draft, saved);
  // Whole minutes read as minutes; any other value is shown and edited in seconds.
  const [unit, setUnit] = useState<"m" | "s">(() => ((saved?.down_after ?? 300) % 60 === 0 ? "m" : "s"));
  useEffect(() => {
    setDirty("notify", dirty);
    return () => setDirty("notify", false);
  }, [dirty, setDirty]);
  const map = useMemo(() => issuesUnder(issues, "notify"), [issues]);
  const err = (f: string) => fieldIssues(map, f);
  const chErr = useIssueTexts(err("channels"));
  const delayErr = useIssueTexts(err("down_after"));
  const titleErr = useIssueTexts(err(`templates.${event}.title`));
  const bodyErr = useIssueTexts(err(`templates.${event}.body`));

  if (!config || !cur) return null;
  // Without a channel there is nothing to set yet.
  if (config.channels.length === 0 && !dirty) {
    return (
      <SectionCard title={t("notify.title")} description={t("notify.desc")}>
        <p className="text-sm text-kumo-subtle">{t("notify.addFirst")}</p>
      </SectionCard>
    );
  }
  // Template issues count as shown only for the template on screen.
  const shownTpl = new RegExp(`^templates\\.${event}\\.(title|body)$`);
  const others = issues.filter((i) => {
    if (!i.path.startsWith("notify.")) return true;
    const rest = i.path.slice(7);
    return !(NOTIFY_FIELDS.test(rest) || shownTpl.test(rest));
  });
  const tplIssues = (ev: NotifyEvent) => issues.some((i) => i.path.startsWith(`notify.templates.${ev}.`));
  const reworded = NOTIFY_EVENTS.filter((ev) => cur.templates[ev].title || cur.templates[ev].body);
  // What fewer default channels change: notify steps left with none block
  // the save; everything else that reaches fewer channels is confirmed first.
  const changes = draft ? receiverChanges(config, { ...config, notify: cur }) : [];
  const blocking = changes.filter((c) => c.step !== null && c.left.length === 0);
  const narrowed = changes.filter((c) => !blocking.includes(c));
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
    const out = await saveConfig({ ...config, notify: draft }, [], config);
    setSaving(false);
    if (!out) return;
    if (!out.saved) {
      if (out.reason) return;
      setIssues(out.issues);
      // Show the template that holds the first issue when no field above it has one.
      const fields = out.issues.some((i) => i.path.startsWith("notify.") && NOTIFY_FIELDS.test(i.path.slice(7)));
      const tab = NOTIFY_EVENTS.find((ev) => out.issues.some((i) => i.path.startsWith(`notify.templates.${ev}.`)));
      if (!fields && tab) setEvent(tab);
      focusError();
      toast({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
      return;
    }
    // The read-back failed: keep the draft until the page reloads.
    if (!out.loaded) return;
    setIssues([]);
    setDraft(null);
  }

  return (
    <div ref={box}>
    <SectionCard
      title={t("notify.title")}
      description={t("notify.desc")}
      action={dirty ? <Badge variant="warning">{t("common.unsaved")}</Badge> : undefined}
    >
      {/* Nothing can change while a save is on its way, so the reply never drops new input. */}
      <fieldset disabled={saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
      <Field label={t("notify.channels")} errors={chErr} description={t("notify.channelsDesc")}>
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
      </Field>
      {cur.channels.length === 0 && <Banner variant="secondary" size="sm" title={t("notify.off")} />}
      {blocking.length > 0 && (
        <Banner
          variant="error"
          size="sm"
          title={t("notify.blockedTitle")}
          description={<ReceiverList changes={blocking} />}
        />
      )}

      <div className="grid gap-3 rounded-lg border border-kumo-line p-3">
        {SWITCHES.map((ev) => (
          <SwitchRow
            key={ev}
            label={t(`notify.event.${ev}`)}
            description={t(`notify.event.${ev}Desc`)}
            checked={cur[ev]}
            onChange={(on) => set({ [ev]: on })}
          />
        ))}
      </div>

      <div className="grid gap-4 @md:grid-cols-[minmax(0,18rem)_minmax(0,8rem)]">
        {unit === "m" ? (
          <NumberField
            label={t("notify.downAfter")}
            value={cur.down_after / 60}
            errors={delayErr}
            min={1}
            max={1440}
            description={t("notify.downAfterDesc")}
            onChange={(min) => set({ down_after: min * 60 })}
          />
        ) : (
          <NumberField
            label={t("notify.downAfterSec")}
            value={cur.down_after}
            errors={delayErr}
            min={60}
            max={86400}
            description={t("notify.downAfterSecDesc")}
            onChange={(secs) => set({ down_after: secs })}
          />
        )}
        <SelectField<"m" | "s">
          label={t("notify.unit")}
          value={unit}
          items={{ m: t("notify.unit.m"), s: t("notify.unit.s") }}
          onChange={(next) => {
            setUnit(next);
            // Seconds that are not whole minutes round up when switching to minutes.
            if (next === "m" && cur.down_after % 60 !== 0) set({ down_after: Math.ceil(cur.down_after / 60) * 60 });
          }}
        />
      </div>

      <Advanced
        title={t("notify.templates")}
        summary={
          reworded.length > 0
            ? t("notify.templatesCustom", { names: reworded.map((ev) => t(`notify.event.${ev}`)).join(" · ") })
            : t("notify.templatesDesc")
        }
        forceOpen={NOTIFY_EVENTS.some(tplIssues)}
      >
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <Tabs
            variant="segmented"
            tabs={NOTIFY_EVENTS.map((ev) => ({
              value: ev,
              label: tplIssues(ev) ? (
                <span className="inline-flex items-center gap-1.5">
                  {t(`notify.event.${ev}`)}
                  <span aria-hidden className="size-1.5 rounded-full bg-kumo-danger" />
                  <span className="sr-only">{t("notify.tplHasIssue")}</span>
                </span>
              ) : (
                t(`notify.event.${ev}`)
              ),
            }))}
            value={event}
            onValueChange={(v) => setEvent(v as NotifyEvent)}
          />
          <Button
            size="sm"
            variant="secondary"
            disabled={!tpl.title && !tpl.body}
            onClick={() => setTpl({ title: "", body: "" })}
          >
            {t("notify.restore")}
          </Button>
        </div>
        {/* The other events say when they are sent next to their switches. */}
        {event === "success" && <p className="text-xs text-kumo-subtle">{t("notify.event.successDesc")}</p>}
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
      </Advanced>
      </fieldset>

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 ? (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={others} />
              {NOTIFY_EVENTS.filter((ev) => ev !== event && tplIssues(ev)).map((ev) => (
                <span key={ev}>
                  <Button size="sm" variant="secondary" onClick={() => setEvent(ev)}>
                    {t("notify.showTemplate", { name: t(`notify.event.${ev}`) })}
                  </Button>
                </span>
              ))}
            </>
          ) : last ? (
            <span className="flex flex-wrap items-center gap-2 text-xs text-kumo-subtle">
              <span>{t("notify.last")}</span>
              <Badge variant={last.ok ? "success" : "error"}>{last.ok ? t("result.ok") : t("result.failed")}</Badge>
              {last.kind && <span>{translateOr(lang, "notify.kind", last.kind)}</span>}
              <Ago secs={last.time} now={now} />
              {last.message && !last.ok && <span data-raw-value="true" lang="zh-CN">{last.message}</span>}
              {(last.channels ?? []).filter((c) => c.state !== "delivered").map((c) => (
                <span key={c.id}>
                  <span data-raw-value="true">{c.id}</span>
                  {t("punct.colon")}
                  {translateOr(lang, "delivery.channel", c.state)}
                  <DeliveryCode code={c.code} detail={c.error} />
                </span>
              ))}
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
          <Button
            variant="primary"
            loading={saving}
            disabled={saving || !dirty || blocking.length > 0}
            onClick={(e) => (narrowed.length > 0 ? setConfirmAt(e.currentTarget) : void save())}
          >
            {t("common.save")}
          </Button>
        </div>
      </div>
      <ConfirmDialog
        open={confirmAt !== null}
        anchor={confirmAt}
        onOpenChange={(o) => {
          if (!o) setConfirmAt(null);
        }}
        title={t("notify.narrowTitle")}
        description={t("notify.narrowDesc")}
        confirmLabel={t("common.save")}
        onConfirm={() => {
          setConfirmAt(null);
          void save();
        }}
      >
        <ReceiverList changes={narrowed} />
      </ConfirmDialog>
    </SectionCard>
    </div>
  );
}

/** Rules whose notify steps or problem alerts reach fewer channels, and what is left. */
function ReceiverList({ changes }: { changes: ReceiverChange[] }) {
  const { config, t } = useApp();
  return (
    <ul className="grid max-h-48 gap-0.5 overflow-y-auto text-xs">
      {changes.map((c, i) => (
        <li key={i}>
          <span data-raw-value="true">{c.ruleName}</span>
          {t("punct.colon")}
          {t(c.step === null ? "notify.change.alerts" : "notify.change.step")}
          {" · "}
          {c.left.length > 0 ? t("notify.change.left", { names: channelNames(config, c.left) }) : t("notify.change.none")}
          {c.state !== "enabled" && <> · {t(`ref.state.${c.state}`)}</>}
        </li>
      ))}
    </ul>
  );
}
