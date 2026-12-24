// What the screens of the add wizard share: the card, the choices, the last
// row, and saving the rule a screen put together.
import { useState, type ReactNode } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { IssueList, useErrorFocus } from "../../components/Fields";
import { SectionCard } from "../../components/SectionCard";
import { fieldIssues, issuesUnder } from "../../core/config";
import type { Issue, Rule } from "../../core/types";

/** The ref of a box that just opened: its heading takes the focus. */
function focusHeading(box: HTMLElement | null) {
  const heading = box?.querySelector("h2");
  if (!heading) return;
  heading.tabIndex = -1;
  heading.focus();
}

/** One screen: its heading takes the focus when it opens, and `leave` leaves the wizard. */
export function Screen({
  title,
  description,
  leave = "common.cancel",
  onCancel,
  children,
}: {
  title: string;
  description?: string;
  leave?: "common.cancel" | "common.close";
  onCancel: () => void;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    // A grid of one column: something wide scrolls in place, whatever holds the wizard.
    <div ref={focusHeading} className="grid grid-cols-1">
      <SectionCard
        title={title}
        description={description}
        action={
          <Button size="sm" variant="secondary" onClick={() => onCancel()}>
            {t(leave)}
          </Button>
        }
      >
        {children}
      </SectionCard>
    </div>
  );
}

/** One answer to the screen's question: a name and a line about it. */
export function Choice({ title, description, onClick }: { title: string; description: ReactNode; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="grid min-w-0 cursor-pointer content-start gap-0.5 rounded-lg border border-kumo-line p-3 text-start outline-none hover:bg-kumo-tint focus-visible:ring-2 focus-visible:ring-kumo-ring"
    >
      <span className="text-sm font-medium break-words text-kumo-strong">{title}</span>
      <span className="text-xs text-kumo-subtle">{description}</span>
    </button>
  );
}

/** The last row of a screen: a step back, then `children` to go on. */
export function LastRow({ disabled, onBack, children }: { disabled?: boolean; onBack: () => void; children?: ReactNode }) {
  const { t } = useApp();
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <Button variant="secondary" disabled={disabled} onClick={onBack}>
        {t("common.back")}
      </Button>
      <span className="flex flex-wrap items-center gap-2">{children}</span>
    </div>
  );
}

/** Adds the rule a screen put together; what the save refused is shown by its fields and in `Actions`. */
export function useCreateRule(onClose: (created?: string) => void) {
  const { config, enabled, notify, saveConfig, t } = useApp();
  const [box, focusError] = useErrorFocus();
  const [refused, setRefused] = useState<{ at: string; issues: Issue[] }>({ at: "", issues: [] });
  const [saving, setSaving] = useState(false);

  async function create(rule: Rule) {
    if (!config) return;
    setSaving(true);
    const out = await saveConfig({ ...config, rules: [...config.rules, rule] }, [], config);
    setSaving(false);
    if (out?.saved) {
      if (!enabled) notify({ title: t("wizard.off"), variant: "warning" });
      onClose(rule.id);
    } else if (out && !out.reason) {
      setRefused({ at: `rules.${config.rules.length}`, issues: out.issues });
      focusError();
    }
  }

  const map = issuesUnder(refused.issues, refused.at);
  return { box, saving, create, refused, issuesOf: (field: string) => fieldIssues(map, field) };
}

/** The last row with Create rule after `children`, and above it what the save refused. `fields` show their own issues. */
export function Actions({
  form: { refused, saving, create },
  rule,
  fields,
  onBack,
  children,
}: {
  form: ReturnType<typeof useCreateRule>;
  rule: Rule;
  fields: string[];
  onBack: () => void;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    <div className="grid gap-3">
      {refused.issues.length > 0 && (
        <div className="grid gap-1">
          <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: refused.issues.length })}</span>
          <IssueList issues={refused.issues.filter((i) => !fields.some((f) => i.path === `${refused.at}.${f}`))} />
        </div>
      )}
      <LastRow disabled={saving} onBack={onBack}>
        {children}
        <Button variant="primary" loading={saving} disabled={saving} onClick={() => void create(rule)}>
          {t("apps.createRule")}
        </Button>
      </LastRow>
    </div>
  );
}
