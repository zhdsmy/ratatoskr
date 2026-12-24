// Words for a rule's run summary (core/format.ts runSummary): one short badge
// and one sentence. The overview, the rule list and the run record share them.
import { Badge } from "@cloudflare/kumo/components/badge";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp, type TabId } from "../app/context";
import { SEVERITY_VARIANT, type RunSummary, type Severity } from "../core/format";
import { hasKey, translateOr, type MessageKey } from "../i18n";
import type { StepResult } from "../core/types";
import { reasonKey, stepTitle } from "./Bits";

export function useRunText() {
  const { lang, t } = useApp();
  /** The text of the first of `keys` that exists. */
  const first = (...keys: string[]) => t(keys.find(hasKey) as MessageKey);

  /** Why a step failed or was skipped, from its codes only. */
  const why = (step: StepResult): string => {
    const key = reasonKey(step);
    if (key) return t(key);
    if (step.class) return translateOr(lang, "class", step.class);
    return "";
  };

  /** The run in one sentence: the failure first, else how it ended. */
  const sentence = (sum: RunSummary): string => {
    const { linkage } = sum;
    let text = first(`summary.linkage.${linkage.code}`, `summary.badge.${linkage.code}`);
    if ((linkage.code === "failed" || linkage.code === "staleFailed") && linkage.first) {
      const step = stepTitle(linkage.first, lang);
      const reason = why(linkage.first);
      text = reason ? t("summary.failedStep", { step, reason }) : t("summary.failedStepBare", { step });
      if (linkage.more) text += t("summary.more", { n: linkage.more });
    }
    return linkage.published ? t("summary.published", { rest: text }) : text;
  };

  /** The badge: the run's state, or the notification's when only that went wrong. */
  const badge = (sum: RunSummary): { text: string; severity: Severity } => {
    const { linkage, notice } = sum;
    if (linkage.code === "ok" && notice && ["failed", "partial", "queued", "review"].includes(notice.code)) {
      return { text: t(`summary.badge.notice.${notice.code}` as MessageKey), severity: notice.severity };
    }
    return { text: t(`summary.badge.${linkage.code}` as MessageKey), severity: linkage.severity };
  };

  // Mapping codes that are session phases read as the phase.
  const mapping = (sum: RunSummary): string => first(`summary.mapping.${sum.mapping.code}`, `phase.${sum.mapping.code}`);

  /** Every kind of notification outcome when there is more than one, e.g. "1 failed · 1 sending". */
  const counts = (sum: RunSummary): string => {
    const c = sum.notice?.counts;
    const parts = c ? (["failed", "queued", "review", "delivered"] as const).filter((k) => c[k] > 0) : [];
    const list = parts.map((k) => t(`summary.count.${k}`, { n: c![k] })).join(" · ");
    return parts.length > 1 || (parts.length && sum.notice?.code === "partial") ? t("common.notifications") + t("punct.colon") + list : "";
  };

  return { sentence, badge, mapping, why, counts };
}

/** The run's badge and sentence. */
export function RunLine({ sum }: { sum: RunSummary }) {
  const { badge, sentence, counts } = useRunText();
  const b = badge(sum);
  const text = sentence(sum);
  const mixed = counts(sum);
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
      <Badge variant={SEVERITY_VARIANT[b.severity]}>{b.text}</Badge>
      {text !== b.text && <span className="min-w-0 break-words text-sm text-kumo-default">{text}</span>}
      {mixed && <span className="text-xs text-kumo-subtle">{mixed}</span>}
    </span>
  );
}

/** Where to fix what went wrong: connections for an auth failure, diagnostics for DNAT, notifications for a failed notice. */
export function RunJump({ sum }: { sum: RunSummary }) {
  const { setTab, t } = useApp();
  const first = sum.linkage.severity === "error" ? sum.linkage.first : undefined;
  const tab: TabId | null =
    first?.class === "auth" ? "apps"
    : first?.type === "dnat" ? "diagnostics"
    : sum.notice?.code === "failed" || sum.notice?.code === "partial" ? "channels"
    : null;
  if (!tab) return null;
  return (
    <span>
      <Button size="sm" variant="ghost" onClick={() => setTab(tab)}>
        {t(`jump.${tab}` as MessageKey)}
      </Button>
    </span>
  );
}
