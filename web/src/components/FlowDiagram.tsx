// The stage flow of one rule (PLAN §4.8 "流程图"): STUN → public address →
// sync → DNAT → publish → notify, with the failure branch below. Editable
// in the rule editor (nodes open their step), read-only in the rule list.
import { useApp } from "../app/context";
import { channelNames } from "../core/config";
import { translateOr, type MessageKey } from "../i18n";
import type { Config, EventRecord, Rule, RuleStatus, Step, StepResult, UiLang } from "../core/types";

/** What a node shows: a result, a configured state, or nothing yet. */
export type NodeState = "ok" | "failed" | "skipped" | "idle" | "review" | "disabled" | "warning";

interface FlowNode {
  key: string;
  name: string;
  sub: string;
  state: NodeState;
  /** Set in edit mode for step nodes. */
  onClick?: () => void;
}

interface Column {
  key: string;
  title: string;
  nodes: FlowNode[];
}

const GLYPH: Record<NodeState, string> = {
  ok: "✓",
  failed: "✕",
  skipped: "–",
  idle: "",
  review: "!",
  disabled: "–",
  warning: "!",
};
// Shares of the row in the horizontal layout: the address needs the most room.
const WIDTH: Record<string, string> = {
  stun: "@2xl:flex-[0.9_1_0%]",
  mapping: "@2xl:flex-[1.5_1_0%]",
  stage: "@2xl:flex-[1_1_0%]",
};

const TONE: Record<NodeState, string> = {
  ok: "border-kumo-success text-kumo-success",
  failed: "border-kumo-danger text-kumo-danger",
  skipped: "border-kumo-line text-kumo-subtle",
  idle: "border-kumo-line text-kumo-subtle",
  review: "border-kumo-warning text-kumo-warning",
  disabled: "border-kumo-line text-kumo-subtle",
  warning: "border-kumo-warning text-kumo-warning",
};

/** The name a step goes by: its own, its connection's, or its type. */
export function stepLabel(step: Step, config: Config | null, lang: UiLang): string {
  if (step.name) return step.name;
  if (step.type === "app") {
    const app = config?.apps.find((a) => a.id === step.app);
    if (app) return app.name || app.id;
  }
  return translateOr(lang, "step.type", step.type);
}

/** Where the rule's failure notifications go, as text. */
export function alertsText(rule: Rule, config: Config | null, t: (key: MessageKey) => string): string {
  const ids = rule.alerts.mode === "custom" ? rule.alerts.channels : rule.alerts.mode === "global" ? (config?.notify.channels ?? []) : [];
  return ids.length > 0 ? channelNames(config, ids) : t("rule.alerts.off");
}

function resultState(result: StepResult | undefined): NodeState {
  if (!result) return "idle";
  return result.status === "ok" ? "ok" : result.status === "failed" ? "failed" : "skipped";
}

function stepState(step: Step, result: StepResult | undefined): NodeState {
  if (step.review) return "review";
  if (!step.enabled) return "disabled";
  return resultState(result);
}

export function FlowDiagram({
  rule,
  live,
  event,
  onSelect,
}: {
  rule: Rule;
  /** The running session of the saved rule; null for a new one. */
  live: RuleStatus | null;
  /** The event whose results the nodes show. */
  event: EventRecord | null;
  /** Edit mode: called with the `$key` of the step node clicked. */
  onSelect?: (key: string) => void;
}) {
  const { config, lang, t } = useApp();
  const word = (state: NodeState) =>
    ({
      ok: t("result.ok"),
      failed: t("result.failed"),
      skipped: t("result.skipped"),
      idle: t("flow.state.idle"),
      review: t("step.review.badge"),
      disabled: t("common.disabled"),
      warning: "",
    })[state];
  const results = event?.steps ?? [];
  const stepNode = (s: Step): FlowNode => {
    const state = stepState(s, results.find((r) => r.id === s.id && r.stage === s.stage));
    return {
      key: s.$key ?? s.id,
      name: stepLabel(s, config, lang),
      sub: word(state),
      state,
      onClick: onSelect && s.$key ? () => onSelect(s.$key!) : undefined,
    };
  };

  const down = (live?.down_since ?? 0) > 0 || live?.phase === "failing";
  const phase = !rule.enabled ? "disabled" : (live?.phase ?? "") || "idle";
  const dnat = results.find((r) => r.stage === "dnat");
  const dnatState = resultState(dnat);
  const columns: Column[] = [
    {
      key: "stun",
      title: t("flow.stun"),
      nodes: [{
        key: "stun",
        name: `${rule.proto.toUpperCase()} ${rule.local_port}`,
        sub: translateOr(lang, "phase", phase),
        state: !rule.enabled ? "disabled" : down ? "warning" : live?.phase === "mapped" ? "ok" : "idle",
      }],
    },
    {
      key: "mapping",
      title: t("flow.mapping"),
      nodes: [{
        key: "mapping",
        name: live?.mapped ?? event?.addr ?? "—",
        sub: "",
        state: !rule.enabled ? "disabled" : down ? "warning" : live?.mapped ? "ok" : "idle",
      }],
    },
    ...stageColumn("sync"),
    {
      key: "dnat",
      title: t("stage.dnat"),
      nodes: [{
        key: "dnat",
        name: t(`flow.dnat.${rule.dnat.mode}`),
        sub: dnat ? word(dnatState) : "",
        state: rule.dnat.mode === "follow" ? dnatState : "idle",
      }],
    },
    ...stageColumn("publish"),
    ...stageColumn("notify"),
  ];

  function stageColumn(stage: Step["stage"]): Column[] {
    const steps = rule.steps.filter((s) => s.stage === stage);
    // A stage without steps is folded.
    return steps.length === 0 ? [] : [{ key: stage, title: t(`stage.${stage}`), nodes: steps.map(stepNode) }];
  }

  return (
    <div className={`grid gap-3 ${rule.enabled ? "" : "opacity-60"}`}>
      <ol
        aria-label={t("flow.label", { name: rule.name || rule.id })}
        className="flex flex-col @2xl:flex-row @2xl:items-start"
      >
        {columns.map((col, i) => (
          <li key={col.key} className={`flex min-w-0 flex-col @2xl:flex-row @2xl:items-start ${WIDTH[col.key] ?? WIDTH.stage}`}>
            {i > 0 && (
              <span
                aria-hidden
                className="ms-5 h-4 w-px shrink-0 bg-kumo-line @2xl:ms-0 @2xl:mt-[2.75rem] @2xl:h-px @2xl:w-3"
              />
            )}
            <div className="grid min-w-0 flex-1 gap-1">
              <span className="truncate text-xs text-kumo-subtle">{col.title}</span>
              <ol className="grid gap-1.5">
                {col.nodes.map((n) => (
                  <li key={n.key} className="min-w-0">
                    <Node node={n} />
                  </li>
                ))}
              </ol>
            </div>
          </li>
        ))}
      </ol>
      <p className="flex min-w-0 items-center gap-2 text-xs text-kumo-subtle">
        <span aria-hidden className="w-6 shrink-0 border-t border-dashed border-kumo-danger" />
        <span className="shrink-0">{t("flow.failure")}</span>
        <span data-raw-value="true" className="truncate">{alertsText(rule, config, t)}</span>
      </p>
    </div>
  );
}

function Node({ node }: { node: FlowNode }) {
  const body = (
    <>
      <span
        aria-hidden
        className={`flex size-5 shrink-0 items-center justify-center rounded-full border text-xs leading-none ${TONE[node.state]}`}
      >
        {GLYPH[node.state]}
      </span>
      <span className="grid min-w-0 text-start">
        <span data-raw-value="true" className="truncate text-sm text-kumo-strong">{node.name}</span>
        {node.sub && <span className="truncate text-xs text-kumo-subtle">{node.sub}</span>}
      </span>
    </>
  );
  const cls = "flex h-12 w-full min-w-0 items-center gap-1.5 rounded-lg border border-kumo-line bg-kumo-base px-2";
  const title = node.sub ? `${node.name} · ${node.sub}` : node.name;
  return node.onClick ? (
    <button type="button" title={title} className={`${cls} cursor-pointer hover:bg-kumo-recessed`} onClick={node.onClick}>
      {body}
    </button>
  ) : (
    <div title={title} className={cls}>
      {body}
    </div>
  );
}

const DOT: Record<string, string> = {
  ok: "bg-kumo-success",
  failed: "bg-kumo-danger",
  skipped: "border border-kumo-line bg-kumo-base",
};

/** One dot per step result of an event, in stage order (the overview's compact flow). */
export function StepDots({ steps }: { steps: StepResult[] }) {
  const { lang, t } = useApp();
  if (steps.length === 0) return null;
  return (
    <ul aria-label={t("overview.stepDots")} className="flex flex-wrap items-center gap-1">
      {steps.map((r, i) => {
        const text = `${r.name || translateOr(lang, "step.type", r.type)} · ${translateOr(lang, "result", r.status)}`;
        return (
          <li key={`${r.id}-${i}`} title={text} className={`size-2.5 rounded-full ${DOT[r.status] ?? DOT.skipped}`}>
            <span className="sr-only">{text}</span>
          </li>
        );
      })}
    </ul>
  );
}
