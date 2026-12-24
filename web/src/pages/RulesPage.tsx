import { useEffect, useId, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Button } from "@cloudflare/kumo/components/button";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp } from "../app/context";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { IssueList } from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { useRunText } from "../components/RunSummary";
import { runSummary, SEVERITY_VARIANT } from "../core/format";
import type { Issue, Rule } from "../core/types";
import { Onboarding } from "./home/Onboarding";
import { AddWizard } from "./rules/AddWizard";
import { RuleEditor } from "./rules/RuleEditor";
import { RuleRunPanel } from "./rules/RuleRunPanel";

function dnatSummary(rule: Rule, t: ReturnType<typeof useApp>["t"]): string {
  switch (rule.dnat.mode) {
    case "none":
      return t("rules.dnatNone");
    case "fixed":
      return `→ ${rule.dnat.host}:${rule.dnat.port}`;
    case "follow":
      return t("rules.dnatFollow", { host: rule.dnat.host });
  }
}

/** The rule list's hint when the live run needs a look: failed, waiting for review, or skipped. */
function RowHint({ ruleId }: { ruleId: string }) {
  const { running, status } = useApp();
  const { badge, mapping } = useRunText();
  const live = status?.rules.find((r) => r.id === ruleId) ?? null;
  const sum = runSummary({ running }, live, live?.last_event ?? null);
  if (!sum.active || (sum.severity !== "error" && sum.severity !== "warn")) return null;
  const run = sum.linkage.severity === "error" || sum.linkage.severity === "warn" || sum.notice?.severity === "error" || sum.notice?.severity === "warn";
  if (run) {
    const b = badge(sum);
    return <Badge variant={SEVERITY_VARIANT[b.severity]}>{b.text}</Badge>;
  }
  return <Badge variant={SEVERITY_VARIANT[sum.mapping.severity]}>{mapping(sum)}</Badge>;
}

export function RulesPage() {
  const { config, status, editRequest, runRequest, saveConfig, confirmDiscard, notify, t } = useApp();
  // Open run records by rule ID; they survive saves, follow renames and go with deletes.
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [editing, setEditing] = useState<{ rule: Rule; issues?: Issue[] } | null>(null);
  const [adding, setAdding] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<{ rule: Rule; anchor: HTMLElement; issues?: Issue[] } | null>(null);
  const [toggling, setToggling] = useState<string | null>(null);
  const triggers = useRef(new Map<string, HTMLButtonElement>());
  const headings = useRef(new Map<string, HTMLHeadingElement>());
  const [focusRun, setFocusRun] = useState<{ id: string; seq: number } | null>(null);
  const [focusTrigger, setFocusTrigger] = useState<string | null>(null);
  const panelBase = useId();

  useEffect(() => {
    if (!editRequest || !config) return;
    const rule = editRequest.draft ?? config.rules.find((r) => r.id === editRequest.id);
    if (!rule) return;
    // Replacing an editor with unsaved changes asks first.
    if (editing && editing.rule.$key !== rule.$key && !confirmDiscard(["rule-editor"])) return;
    setAdding(false);
    setEditing({ rule });
    // Only a new request opens the editor, not every config reload.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editRequest?.seq]);

  // "View record" from the overview or the editor: open that rule's record and focus its heading.
  function showRecord(id: string, seq: number) {
    setEditing(null);
    setExpanded((e) => new Set(e).add(id));
    setFocusRun({ id, seq });
  }
  useEffect(() => {
    if (!runRequest || !config) return;
    if (!config.rules.some((r) => r.id === runRequest.id)) return;
    if (editing && !confirmDiscard(["rule-editor"])) return;
    showRecord(runRequest.id, runRequest.seq);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runRequest?.seq]);
  useEffect(() => {
    if (!focusRun || editing) return;
    headings.current.get(focusRun.id)?.focus();
    setFocusRun(null);
  }, [focusRun, editing]);
  useEffect(() => {
    if (focusTrigger === null) return;
    triggers.current.get(focusTrigger)?.focus();
    setFocusTrigger(null);
  }, [focusTrigger]);

  // Drop records of rules that no longer exist.
  useEffect(() => {
    if (!config) return;
    setExpanded((e) => {
      const ids = new Set(config.rules.map((r) => r.id));
      const next = new Set([...e].filter((id) => ids.has(id)));
      return next.size === e.size ? e : next;
    });
  }, [config]);

  if (!config) return null;
  if (editing) {
    return (
      <RuleEditor
        key={editing.rule.$key}
        initial={editing.rule}
        initialIssues={editing.issues}
        onClose={() => setEditing(null)}
        onRenamed={(from, to) =>
          setExpanded((e) => {
            if (!e.has(from)) return e;
            const next = new Set(e);
            next.delete(from);
            next.add(to);
            return next;
          })
        }
        onShowRecord={(id) => showRecord(id, Date.now())}
      />
    );
  }

  if (adding) {
    return (
      <AddWizard
        onClose={() => setAdding(false)}
        onOpenEditor={(rule) => {
          setAdding(false);
          setEditing({ rule });
        }}
      />
    );
  }

  async function toggle(rule: Rule, enabled: boolean) {
    if (!config) return;
    setToggling(rule.id);
    const rules = config.rules.map((r) => (r.id === rule.id ? { ...r, enabled } : r));
    const out = await saveConfig({ ...config, rules }, [], config);
    if (out && !out.saved && !out.reason) {
      notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
      // Open the editor with the issues, so each shows by its field.
      setEditing({ rule: { ...rule, enabled }, issues: out.issues });
    }
    setToggling(null);
  }

  async function remove(target: { rule: Rule; anchor: HTMLElement }) {
    if (!config) return;
    const out = await saveConfig({ ...config, rules: config.rules.filter((r) => r.id !== target.rule.id) }, [], config);
    if (out?.saved) {
      setDeleteTarget(null);
      setExpanded((e) => {
        const next = new Set(e);
        next.delete(target.rule.id);
        return next;
      });
    } else if (out && !out.reason) {
      setDeleteTarget({ ...target, issues: out.issues });
    } else {
      setDeleteTarget(null);
    }
  }

  return (
    <div className="grid gap-4">
      <SectionCard
        title={t("rules.title")}
        description={t("rules.desc")}
        action={
          <Button variant="primary" onClick={() => setAdding(true)}>
            {t("rules.new")}
          </Button>
        }
      >
        {config.rules.length === 0 ? (
          <Onboarding onAdd={() => setAdding(true)} />
        ) : (
          <ul className="grid gap-3">
            {config.rules.map((rule, index) => {
              const review = rule.steps.some((a) => a.review);
              const key = rule.$key ?? rule.id;
              const open = expanded.has(rule.id);
              const panelId = `${panelBase}-run-${index}`;
              const name = rule.name || rule.id;
              return (
                <li key={key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    {/* The minimum width wraps the buttons on a narrow page instead of squeezing the name. */}
                    <div className="flex min-w-[min(100%,15rem)] flex-1 items-center gap-3">
                      <Switch
                        aria-label={t("rules.enableN", { name })}
                        checked={rule.enabled}
                        disabled={toggling !== null}
                        onCheckedChange={(v) => void toggle(rule, v)}
                      />
                      <div className="grid min-w-0 gap-0.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">
                            {name}
                          </span>
                          <Badge variant={rule.enabled ? "success" : "secondary"}>
                            {rule.enabled ? t("common.enabled") : t("common.disabled")}
                          </Badge>
                          {review && <Badge variant="warning">{t("step.review.badge")}</Badge>}
                          {rule.enabled && <RowHint ruleId={rule.id} />}
                        </span>
                        {/* Groups wrap as a whole, so a separator never ends a line. */}
                        <span className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-kumo-subtle">
                          <span>{t("overview.ruleMeta", { proto: rule.proto.toUpperCase(), port: rule.local_port })}</span>
                          <span data-raw-value="true" className="min-w-0 break-words">{dnatSummary(rule, t)}</span>
                        </span>
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        ref={(el) => {
                          if (el) triggers.current.set(rule.id, el);
                          else triggers.current.delete(rule.id);
                        }}
                        size="sm"
                        variant="secondary"
                        aria-expanded={open}
                        aria-controls={open ? panelId : undefined}
                        onClick={() => {
                          setExpanded((e) => {
                            const next = new Set(e);
                            if (open) next.delete(rule.id);
                            else next.add(rule.id);
                            return next;
                          });
                          if (open) setFocusTrigger(rule.id);
                        }}
                      >
                        {t("rules.record")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={() => setEditing({ rule })}>
                        {t("common.edit")}
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={(e) => setDeleteTarget({ rule, anchor: e.currentTarget })}
                      >
                        {t("common.delete")}
                      </Button>
                    </div>
                  </div>
                  {open && (
                    <RuleRunPanel
                      id={panelId}
                      ruleId={rule.id}
                      name={name}
                      live={status?.rules.find((r) => r.id === rule.id) ?? null}
                      headingRef={(el) => {
                        if (el) headings.current.set(rule.id, el);
                        else headings.current.delete(rule.id);
                      }}
                    />
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </SectionCard>
      <ConfirmDialog
        open={deleteTarget !== null}
        anchor={deleteTarget?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setDeleteTarget(null);
        }}
        title={t("rules.deleteConfirm", { name: deleteTarget?.rule.name || deleteTarget?.rule.id || "" })}
        description={t("rules.deleteConfirmDesc")}
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        onConfirm={() => {
          if (deleteTarget) void remove(deleteTarget);
        }}
      >
        {deleteTarget?.issues && deleteTarget.issues.length > 0 && <IssueList issues={deleteTarget.issues} />}
      </ConfirmDialog>
    </div>
  );
}
