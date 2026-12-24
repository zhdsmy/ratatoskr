// The rules on the home page, one card each in the order of the config: the
// switch, the state, the public address, where it forwards to and how the
// last sync went. Details open in place; the editor and the add wizard take
// the place of the whole list (OverviewPage).
import { useEffect, useId, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Button } from "@cloudflare/kumo/components/button";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp } from "../../app/context";
import { Ago, useDuration } from "../../components/Bits";
import { CopyInline } from "../../components/CopyInline";
import { RunLine, useRunText } from "../../components/RunSummary";
import { DetailItem, SectionCard } from "../../components/SectionCard";
import { runSummary, SEVERITY_VARIANT, shownAddress } from "../../core/format";
import { translateOr } from "../../i18n";
import type { Issue, Rule, RuleStatus } from "../../core/types";
import { RuleRunPanel } from "../rules/RuleRunPanel";
import { Onboarding } from "./Onboarding";

/** Where the focus goes once the list shows: a rule's card, or the record in its details. No such rule: the add button. */
export interface ListFocus {
  id: string;
  record: boolean;
}

export function RuleList({
  expanded,
  onExpand,
  focus,
  onFocused,
  onAdd,
  onEdit,
}: {
  /** IDs of the rules with their details open. */
  expanded: ReadonlySet<string>;
  onExpand: (id: string, open: boolean) => void;
  focus: ListFocus | null;
  onFocused: () => void;
  onAdd: () => void;
  /** Opens the editor, with the problems a refused switch met. */
  onEdit: (rule: Rule, issues?: Issue[]) => void;
}) {
  const { config, running, status, saveConfig, notify, t } = useApp();
  const [toggling, setToggling] = useState(false);
  const cards = useRef(new Map<string, HTMLLIElement>());
  const addButton = useRef<HTMLButtonElement>(null);
  // The card the focus was put on stands out until the focus moves on.
  const [marked, setMarked] = useState<string | null>(null);

  useEffect(() => {
    if (!focus) return;
    const card = cards.current.get(focus.id);
    const target = focus.record ? card?.querySelector<HTMLElement>("section h3") : card;
    (target ?? addButton.current)?.focus();
    setMarked(target && !focus.record ? focus.id : null);
    onFocused();
  }, [focus, onFocused]);

  if (!config) return null;
  const { rules } = config;

  async function toggle(rule: Rule, enabled: boolean) {
    if (!config) return;
    setToggling(true);
    const out = await saveConfig({ ...config, rules: rules.map((r) => (r.id === rule.id ? { ...r, enabled } : r)) }, [], config);
    if (out && !out.saved && !out.reason) {
      notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
      // Each problem shows by its field.
      onEdit({ ...rule, enabled }, out.issues);
    }
    setToggling(false);
  }

  return (
    <SectionCard
      title={t("rules.title")}
      description={t("rules.desc")}
      action={
        rules.length > 0 && (
          <Button ref={addButton} variant="primary" onClick={onAdd}>
            {t("rules.new")}
          </Button>
        )
      }
    >
      {rules.length === 0 ? (
        <Onboarding onAdd={onAdd} />
      ) : (
        <ul className="grid gap-3">
          {rules.map((rule) => (
            <RuleCard
              key={rule.$key ?? rule.id}
              cardRef={(el) => {
                if (el) cards.current.set(rule.id, el);
                else cards.current.delete(rule.id);
              }}
              rule={rule}
              // Without the service there is nothing live to say about a rule.
              live={(running && status?.rules.find((r) => r.id === rule.id)) || null}
              marked={marked === rule.id}
              onLeave={() => setMarked(null)}
              toggling={toggling}
              onToggle={(on) => void toggle(rule, on)}
              open={expanded.has(rule.id)}
              onOpen={(open) => onExpand(rule.id, open)}
              onEdit={() => onEdit(rule)}
            />
          ))}
        </ul>
      )}
    </SectionCard>
  );
}

function RuleCard({
  rule,
  live,
  cardRef,
  marked,
  onLeave,
  toggling,
  onToggle,
  open,
  onOpen,
  onEdit,
}: {
  rule: Rule;
  live: RuleStatus | null;
  cardRef: (el: HTMLLIElement | null) => void;
  marked: boolean;
  onLeave: () => void;
  toggling: boolean;
  onToggle: (on: boolean) => void;
  open: boolean;
  onOpen: (open: boolean) => void;
  onEdit: () => void;
}) {
  const { running, status, t } = useApp();
  const { mapping } = useRunText();
  const duration = useDuration();
  const id = useId();
  const name = rule.name || rule.id;
  const sum = runSummary({ running }, live, live?.last_event ?? null);
  // The switch shows the saved config; the service may take a moment to follow.
  const active = rule.enabled ? live : null;
  return (
    <li
      ref={cardRef}
      tabIndex={-1}
      aria-labelledby={`${id}-name`}
      onBlur={onLeave}
      className={`grid gap-3 rounded-lg border border-kumo-line p-3 outline-none @md:p-4 ${marked ? "ring-2 ring-kumo-ring" : ""}`}
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        {/* The minimum width wraps the buttons on a narrow page instead of squeezing the name. */}
        <div className="flex min-w-[min(100%,15rem)] flex-1 items-center gap-3">
          <Switch
            aria-label={t("rules.enableN", { name })}
            checked={rule.enabled}
            disabled={toggling}
            onCheckedChange={onToggle}
          />
          <span className="flex min-w-0 flex-wrap items-center gap-2">
            <span id={`${id}-name`} data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">
              {name}
            </span>
            <span className="text-xs text-kumo-subtle">{rule.proto.toUpperCase()}</span>
            <Badge variant={rule.enabled ? SEVERITY_VARIANT[sum.mapping.severity] : "secondary"}>
              {rule.enabled ? mapping(sum) : t("phase.disabled")}
            </Badge>
            {!!active?.down_since && status && (
              <span className="text-xs text-kumo-warning">{t("overview.downFor", { d: duration(status.now - active.down_since) })}</span>
            )}
            {active?.busy && <Badge variant="info">{t("summary.badge.running")}</Badge>}
            {rule.steps.some((s) => s.review) && <Badge variant="warning">{t("summary.badge.review")}</Badge>}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            aria-expanded={open}
            aria-controls={open ? `${id}-details` : undefined}
            onClick={(e) => {
              onOpen(!open);
              // Safari does not focus a clicked button: the focus stays here either way.
              e.currentTarget.focus();
            }}
          >
            {t("common.details")}
          </Button>
          <Button size="sm" variant="secondary" onClick={onEdit}>
            {t("common.edit")}
          </Button>
        </div>
      </div>
      <dl className="grid items-start gap-x-6 gap-y-3 @lg:grid-cols-2">
        {active && (
          <DetailItem label={t("overview.mapped")}>
            <AddressLine rule={active} name={name} />
          </DetailItem>
        )}
        <DetailItem label={t("overview.dnatTarget")}>
          <TargetLine rule={rule} live={active} name={name} />
        </DetailItem>
      </dl>
      {active && (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-kumo-subtle">
          <span className="font-medium">{t("overview.lastSync")}</span>
          <RunLine sum={sum} />
          {active.last_event && status && <Ago secs={active.last_event.time} now={status.now} />}
        </div>
      )}
      {open && <RuleRunPanel id={`${id}-details`} rule={rule} live={live} />}
    </li>
  );
}

/** The current public address in full, else the last one, marked as such. */
function AddressLine({ rule, name }: { rule: RuleStatus; name: string }) {
  const { t } = useApp();
  const shown = shownAddress(rule);
  if (!shown) return <span className="text-kumo-subtle">{t("overview.noAddress")}</span>;
  return (
    <span className="grid gap-1">
      <CopyInline value={shown.addr} label={t(shown.current ? "copy.address" : "copy.lastAddress", { name })} />
      {!shown.current && <span className="text-xs text-kumo-warning">{t("overview.lastMappedNote")}</span>}
    </span>
  );
}

/**
 * Where the rule forwards to. Only a confirmed service's read-back proves a
 * target; until then it is the one set in the rule. A failed switch says why
 * it is not in effect. For TCP also whether the router reached the device.
 */
function TargetLine({ rule, live, name }: { rule: Rule; live: RuleStatus | null; name: string }) {
  const { lang, statusLive, t } = useApp();
  const { mode, host, port } = rule.dnat;
  if (mode === "none") return <span className="text-kumo-subtle">{t("overview.noDnat")}</span>;
  const confirmed = statusLive ? live : null;
  const failed = confirmed?.last_event?.steps.find((s) => s.type === "dnat" && s.status === "failed");
  const target = confirmed?.dnat ?? null;
  return (
    <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
      {target ? (
        <CopyInline value={target} label={t("copy.target", { name })} />
      ) : (
        <span data-raw-value="true" className="text-kumo-subtle">
          {mode === "fixed" ? `${host}:${port}` : t("rules.dnatFollow", { host })}
        </span>
      )}
      {failed ? (
        <>
          <Badge variant="error">{t("overview.dnatInactive")}</Badge>
          {failed.reason && <span className="text-xs text-kumo-danger">{translateOr(lang, "reason", failed.reason)}</span>}
        </>
      ) : !target ? (
        live && <span className="text-xs text-kumo-subtle">{t("overview.dnatUnverified")}</span>
      ) : (
        live?.proto === "tcp" && !!live.target_checked && live.target_ok !== null && (
          <Badge variant={live.target_ok ? "success" : "warning"}>
            {live.target_ok ? t("overview.targetOk") : t("overview.targetBad")}
          </Badge>
        )
      )}
    </span>
  );
}
