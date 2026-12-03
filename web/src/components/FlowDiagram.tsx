// The stage flow of one rule (PLAN §4.8 "流程图"): STUN → public address →
// sync → DNAT → publish → notify, with the failure branch below. Editable
// in the rule editor (nodes open their step), read-only in the rule list,
// where it also replays an event. Particles move by CSS transform only.
import { useApp } from "../app/context";
import { useMotion } from "../app/motion";
import { channelNames } from "../core/config";
import { translateOr, type MessageKey } from "../i18n";
import type { Config, EventRecord, Rule, RuleStatus, Step, StepResult, UiLang } from "../core/types";

/** What a node shows: a result, a configured state, or nothing yet. */
export type NodeState = "ok" | "failed" | "skipped" | "idle" | "running" | "review" | "disabled" | "warning";

/** A connector: particles flowing, one held at its end (STUN down), or a plain line. */
type Link = "flow" | "held" | "off";

/** An event being replayed. */
export interface Replay {
  event: EventRecord;
  /** From `replayCursor`: -1 in the lead-in, the step running, or `steps.length` when done. */
  cursor: number;
}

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
  running: "•",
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
  running: "border-kumo-info text-kumo-info",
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
  running = false,
  replay = null,
  onSelect,
}: {
  rule: Rule;
  /** The running session of the saved rule; null for a new one. */
  live: RuleStatus | null;
  /** The event whose results the nodes show. */
  event: EventRecord | null;
  /** The page runs something for this rule (a step test). */
  running?: boolean;
  /** Shows this event step by step instead of the current state. */
  replay?: Replay | null;
  /** Edit mode: called with the `$key` of the step node clicked. */
  onSelect?: (key: string) => void;
}) {
  const { config, lang, t } = useApp();
  const motion = useMotion();
  const word = (state: NodeState) =>
    ({
      ok: t("result.ok"),
      failed: t("result.failed"),
      skipped: t("result.skipped"),
      idle: t("flow.state.idle"),
      running: t("flow.state.running"),
      review: t("step.review.badge"),
      disabled: t("common.disabled"),
      warning: "",
    })[state];

  const down = (live?.down_since ?? 0) > 0 || live?.phase === "failing";
  const busy = running || !!live?.busy;
  const columns = replay ? replayColumns(replay) : liveColumns();
  // links[i] joins column i - 1 to column i.
  const links = replay ? replayLinks() : liveLinks();

  function liveColumns(): Column[] {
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
    const stage = (stage: Step["stage"]): Column[] => {
      const steps = rule.steps.filter((s) => s.stage === stage);
      // A stage without steps is folded.
      return steps.length === 0 ? [] : [{ key: stage, title: t(`stage.${stage}`), nodes: steps.map(stepNode) }];
    };
    const phase = !rule.enabled ? "disabled" : (live?.phase ?? "") || "idle";
    const dnat = results.find((r) => r.stage === "dnat");
    const dnatState = resultState(dnat);
    return [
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
      ...stage("sync"),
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
      ...stage("publish"),
      ...stage("notify"),
    ];
  }

  // Only the event's own record: steps added or removed since do not show.
  function replayColumns({ event: ev, cursor }: Replay): Column[] {
    const at = (k: number): NodeState => (k < cursor ? resultState(ev.steps[k]) : k === cursor ? "running" : "idle");
    const node = (r: StepResult, k: number): FlowNode => {
      const step = rule.steps.find((s) => s.id === r.id && s.stage === r.stage);
      const state = at(k);
      return {
        key: `${k}`,
        // The pipeline records DNAT only when it follows the public port.
        name: r.stage === "dnat" ? t("flow.dnat.follow") : r.name || (step ? stepLabel(step, config, lang) : translateOr(lang, "step.type", r.type)),
        sub: word(state),
        state,
      };
    };
    const stage = (stage: string): Column[] => {
      const nodes = ev.steps.flatMap((r, k) => (r.stage === stage ? [node(r, k)] : []));
      return nodes.length === 0 ? [] : [{ key: stage, title: t(`stage.${stage as Step["stage"] | "dnat"}`), nodes }];
    };
    const dnat = stage("dnat");
    return [
      { key: "stun", title: t("flow.stun"), nodes: [{ key: "stun", name: `${rule.proto.toUpperCase()} ${rule.local_port}`, sub: "", state: "ok" }] },
      { key: "mapping", title: t("flow.mapping"), nodes: [{ key: "mapping", name: ev.addr ?? "—", sub: "", state: "ok" }] },
      ...stage("sync"),
      ...(dnat.length > 0
        ? dnat
        : [{ key: "dnat", title: t("stage.dnat"), nodes: [{ key: "dnat", name: t(`flow.dnat.${rule.dnat.mode}`), sub: "", state: "idle" as const }] }]),
      ...stage("publish"),
      ...stage("notify"),
    ];
  }

  function liveLinks(): Link[] {
    return columns.map((_, i) => {
      if (i === 0) return "off";
      if (busy) return "flow";
      if (i !== 1 || !rule.enabled) return "off";
      if (down) return "held";
      return live?.phase === "mapped" || live?.phase === "starting" ? "flow" : "off";
    });
  }

  // Particles run up to the column of the step running; none once it is done.
  function replayLinks(): Link[] {
    const reach = replay!.cursor < 0 ? 1 : columns.findIndex((c) => c.nodes.some((n) => n.state === "running"));
    return columns.map((_, i) => (i > 0 && i <= reach ? "flow" : "off"));
  }

  return (
    <div className={`grid gap-3 ${rule.enabled || replay ? "" : "opacity-60"}`} data-replay={replay ? "on" : undefined}>
      <ol
        aria-label={t("flow.label", { name: rule.name || rule.id })}
        className="flex flex-col @2xl:flex-row @2xl:items-start"
      >
        {columns.map((col, i) => (
          <li key={col.key} className={`flex min-w-0 flex-col @2xl:flex-row @2xl:items-start ${WIDTH[col.key] ?? WIDTH.stage}`}>
            {i > 0 && <Connector link={links[i]} moving={motion.active} />}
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

// Dot positions: at the bottom end of a vertical connector, at the right end
// of a horizontal one. The dot is as wide as the track, so the track clips it
// only at the ends.
const DOT_AT_END = "absolute bottom-0 left-0 size-1.5 rounded-full @2xl:bottom-auto @2xl:left-auto @2xl:right-0 @2xl:top-0";

/** The line between two columns, with its particle. Hidden from screen readers. */
function Connector({ link, moving }: { link: Link; moving: boolean }) {
  return (
    <span
      aria-hidden
      data-flow={link}
      className="relative ms-[0.9375rem] flex h-4 w-1.5 shrink-0 justify-center overflow-hidden @2xl:ms-0 @2xl:mt-[2.5625rem] @2xl:h-1.5 @2xl:w-4 @2xl:flex-col"
    >
      <span className="h-full w-px bg-kumo-line @2xl:h-px @2xl:w-full" />
      {link === "flow" && moving && (
        // The mover is the track's size; sliding it in from one track length
        // back carries its dot from one end to the other.
        <span className="rt-particle absolute inset-0 animate-[rt-flow-y_0.9s_linear_infinite] @2xl:animate-[rt-flow-x_0.9s_linear_infinite]">
          <span className={`${DOT_AT_END} bg-kumo-brand`} />
        </span>
      )}
      {link === "held" && <span className={`${DOT_AT_END} bg-kumo-warning`} />}
    </span>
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
