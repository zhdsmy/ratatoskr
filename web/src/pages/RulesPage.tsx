import { useEffect, useId, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { EmptyState } from "../components/Bits";
import { Input } from "@cloudflare/kumo/components/input";
import { Switch } from "@cloudflare/kumo/components/switch";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { useApp } from "../app/context";
import { CHECKBOX_RING } from "../components/checkbox";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { Field, IssueList, TextAreaField, TextField } from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { useRunText } from "../components/RunSummary";
import { newRule } from "../core/config";
import { RpcError } from "../core/rpc";
import { runSummary, SEVERITY_VARIANT } from "../core/format";
import type { Issue, LuckyImportReply, Rule } from "../core/types";
import { RuleEditor } from "./rules/RuleEditor";
import { RuleRunPanel } from "./rules/RuleRunPanel";

function LuckyImport({ onClose }: { onClose: () => void }) {
  const { call, reload, notify, t, tError } = useApp();
  const [source, setSource] = useState<"api" | "json">("api");
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [json, setJson] = useState("");
  // Lucky callback scripts may hold tokens: they stay behind unless asked for.
  const [scripts, setScripts] = useState(false);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<LuckyImportReply | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const tokenId = useId();

  async function run() {
    setRunning(true);
    setError(null);
    setResult(null);
    try {
      const input = { ...(source === "api" ? { url: url.trim(), token } : { json }), include_scripts: scripts };
      const reply = await call<LuckyImportReply>("import_lucky", input, { async: true, timeoutMs: 120_000 });
      setResult(reply);
      // The export and the token may hold secrets: drop them once used.
      setToken("");
      setJson("");
      if (reply.imported.length > 0) {
        notify({ title: t("lucky.imported", { n: reply.imported.length }), variant: "success" });
        await reload();
      }
    } catch (e) {
      setError(tError(e));
    } finally {
      setRunning(false);
    }
  }

  const ready = source === "api" ? url.trim() !== "" && token !== "" : json.trim() !== "";
  return (
    <SectionCard
      title={t("lucky.title")}
      description={t("lucky.desc")}
      action={
        <Button size="sm" variant="secondary" onClick={onClose}>
          {t("common.close")}
        </Button>
      }
    >
      <Tabs
        variant="segmented"
        tabs={[
          { value: "api", label: t("lucky.fromApi") },
          { value: "json", label: t("lucky.fromJson") },
        ]}
        value={source}
        onValueChange={(v) => setSource(v as "api" | "json")}
      />
      {source === "api" ? (
        <div className="grid gap-4 @md:grid-cols-2">
          <TextField
            label={t("lucky.url")}
            value={url}
            mono
            inputMode="url"
            placeholder="http://192.168.77.1:16601"
            description={t("lucky.urlDesc")}
            onChange={setUrl}
          />
          <Field label={t("lucky.token")} htmlFor={tokenId} description={t("lucky.tokenDesc")}>
            <Input
              id={tokenId}
              type="password"
              passwordManagerIgnore
              className="w-full font-mono"
              value={token}
              autoComplete="off"
              onChange={(e) => setToken(e.target.value)}
            />
          </Field>
        </div>
      ) : (
        <div className="grid gap-2">
          <TextAreaField
            label={t("lucky.json")}
            value={json}
            rows={6}
            description={t("lucky.jsonDesc")}
            onChange={setJson}
          />
          <div>
            <input
              ref={fileRef}
              type="file"
              accept=".json,application/json,text/plain"
              className="hidden"
              onChange={async (e) => {
                const file = e.target.files?.[0];
                if (file) setJson(await file.text());
                e.target.value = "";
              }}
            />
            <Button size="sm" variant="secondary" onClick={() => fileRef.current?.click()}>
              {t("lucky.chooseFile")}
            </Button>
          </div>
        </div>
      )}
      <div className="grid gap-1">
        <Checkbox
          className={CHECKBOX_RING}
          label={t("lucky.scripts")}
          checked={scripts}
          onCheckedChange={(on) => setScripts(on === true)}
        />
        <p className={`text-xs ${scripts ? "text-kumo-warning" : "text-kumo-subtle"}`}>{t("lucky.scriptsDesc")}</p>
      </div>
      <Banner variant="secondary" size="sm" title={t("lucky.note")} />
      {error && <Banner variant="error" role="alert" size="sm" title={error} />}
      {result && (
        <div className="grid gap-3 rounded-lg border border-kumo-line bg-kumo-recessed p-3 text-sm">
          {result.found !== undefined && (
            <span className="text-xs text-kumo-subtle">
              {t("lucky.found", { n: result.found })}
              {(result.over_limit ?? 0) > 0 && <> {t("lucky.overLimit", { n: result.over_limit ?? 0 })}</>}
            </span>
          )}
          <ReloadedNote reloaded={result.reloaded} />
          {(result.review ?? []).length > 0 && (
            <Banner
              variant="alert"
              size="sm"
              title={t("lucky.reviewTitle", { n: result.review?.length ?? 0 })}
              description={t("lucky.reviewDesc")}
            />
          )}
          {(result.scripts_skipped ?? []).length > 0 && (
            <div className="grid gap-1">
              <span className="font-medium text-kumo-strong">{t("lucky.scriptsSkipped", { n: result.scripts_skipped?.length ?? 0 })}</span>
              <span className="text-xs text-kumo-subtle">{t("lucky.scriptsSkippedDesc")}</span>
              <span data-raw-value="true" className="font-mono text-xs text-kumo-default">
                {result.scripts_skipped?.map((s) => s.rule).join(" · ")}
              </span>
            </div>
          )}
          <div className="grid gap-1">
            <span className="font-medium text-kumo-strong">{t("lucky.importedTitle", { n: result.imported.length })}</span>
            {result.imported.length > 0 ? (
              <span data-raw-value="true" className="font-mono text-xs text-kumo-default">
                {result.imported.join(" · ")}
              </span>
            ) : (
              <span className="text-xs text-kumo-subtle">{t("common.none")}</span>
            )}
          </div>
          {result.skipped.length > 0 && (
            <div className="grid gap-1">
              <span className="font-medium text-kumo-strong">{t("lucky.skippedTitle", { n: result.skipped.length })}</span>
              <ul className="grid gap-0.5 text-xs">
                {result.skipped.map((s, i) => (
                  <li key={i}>
                    <span data-raw-value="true" className="text-kumo-default">{s.name}</span>
                    {" · "}
                    <span data-raw-value="true" lang="zh-CN" className="text-kumo-subtle">{s.reason}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
      <div className="flex justify-end">
        <Button variant="primary" loading={running} disabled={running || !ready} onClick={() => void run()}>
          {t("lucky.run")}
        </Button>
      </div>
    </SectionCard>
  );
}

/** `reloaded` of an import or a link: whether the daemon picked the change up. */
export function ReloadedNote({ reloaded }: { reloaded?: LuckyImportReply["reloaded"] }) {
  const { t, tError } = useApp();
  if (reloaded === undefined || reloaded === true) return null;
  if (reloaded === false) return <span className="text-xs text-kumo-subtle">{t("save.doneNotRunning")}</span>;
  return (
    <Banner
      variant="alert"
      size="sm"
      title={t("save.reloadFailed")}
      description={
        <span data-raw-value="true" lang="zh-CN">
          {reloaded.error || tError(new RpcError(reloaded.code ?? "unknown"))}
        </span>
      }
    />
  );
}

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
  const [showImport, setShowImport] = useState(false);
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
      {showImport && <LuckyImport onClose={() => setShowImport(false)} />}
      <SectionCard
        title={t("rules.title")}
        description={t("rules.desc")}
        action={
          <>
            {!showImport && (
              <Button variant="secondary" onClick={() => setShowImport(true)}>
                {t("lucky.open")}
              </Button>
            )}
            <Button variant="primary" onClick={() => setEditing({ rule: newRule(config) })}>
              {t("rules.new")}
            </Button>
          </>
        }
      >
        {config.rules.length === 0 ? (
          <EmptyState title={t("rules.empty")} description={t("rules.emptyDesc")} />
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
