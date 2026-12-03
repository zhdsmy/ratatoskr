import { useEffect, useId, useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Empty } from "@cloudflare/kumo/components/empty";
import { Input } from "@cloudflare/kumo/components/input";
import { Switch } from "@cloudflare/kumo/components/switch";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { useApp } from "../app/context";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { FlowDiagram } from "../components/FlowDiagram";
import { Field, TextAreaField, TextField } from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { newRule } from "../core/config";
import { formatTime } from "../core/format";
import { translateOr } from "../i18n";
import type { LuckyImportReply, Rule, RuleStatus } from "../core/types";
import { RuleEditor } from "./rules/RuleEditor";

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

function LuckyImport({ onClose }: { onClose: () => void }) {
  const { call, reload, notify, t, tError } = useApp();
  const [source, setSource] = useState<"api" | "json">("api");
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [json, setJson] = useState("");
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
      const input = source === "api" ? { url: url.trim(), token } : { json };
      const reply = await call<LuckyImportReply>("import_lucky", input, { async: true, timeoutMs: 120_000 });
      setResult(reply);
      setToken("");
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
      <Banner variant="secondary" size="sm" title={t("lucky.note")} />
      {error && <Banner variant="error" role="alert" size="sm" title={error} />}
      {result && (
        <div className="grid gap-3 rounded-lg border border-kumo-line bg-kumo-recessed p-3 text-sm">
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
                    <span data-raw-value="true" className="text-kumo-subtle">{s.reason}</span>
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

/** The read-only flow of a saved rule with the results of its last event. */
function RuleFlow({ rule, live }: { rule: Rule; live: RuleStatus | null }) {
  const { lang, t } = useApp();
  const ev = live?.last_event ?? null;
  return (
    <div className="grid gap-3 border-t border-kumo-line pt-3">
      <span className="text-xs text-kumo-subtle">
        {ev ? t("flow.last", { event: translateOr(lang, "event", ev.kind), time: formatTime(ev.time) }) : t("flow.never")}
      </span>
      <FlowDiagram rule={rule} live={live} event={ev} />
    </div>
  );
}

export function RulesPage() {
  const { config, status, editRequest, saveConfig, notify, t } = useApp();
  const [flows, setFlows] = useState<Set<string>>(() => new Set());
  const [editing, setEditing] = useState<Rule | null>(null);
  const [showImport, setShowImport] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<{ rule: Rule; anchor: HTMLElement } | null>(null);
  const [toggling, setToggling] = useState<string | null>(null);

  useEffect(() => {
    if (!editRequest || !config) return;
    const rule = editRequest.draft ?? config.rules.find((r) => r.id === editRequest.id);
    if (rule) setEditing(rule);
    // Only a new request opens the editor, not every config reload.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editRequest?.seq]);

  if (!config) return null;
  if (editing) {
    return <RuleEditor key={editing.$key} initial={editing} onClose={() => setEditing(null)} />;
  }

  async function toggle(rule: Rule, enabled: boolean) {
    if (!config) return;
    setToggling(rule.id);
    const rules = config.rules.map((r) => (r.id === rule.id ? { ...r, enabled } : r));
    const out = await saveConfig({ ...config, rules }, []);
    if (out && !out.saved) {
      notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
      setEditing({ ...rule, enabled });
    }
    setToggling(null);
  }

  async function remove(rule: Rule) {
    if (!config) return;
    await saveConfig({ ...config, rules: config.rules.filter((r) => r.id !== rule.id) }, []);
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
            <Button variant="primary" onClick={() => setEditing(newRule(config))}>
              {t("rules.new")}
            </Button>
          </>
        }
      >
        {config.rules.length === 0 ? (
          <Empty size="sm" title={t("rules.empty")} description={t("rules.emptyDesc")} />
        ) : (
          <ul className="grid gap-3">
            {config.rules.map((rule) => {
              const review = rule.steps.some((a) => a.review);
              const key = rule.$key ?? rule.id;
              const flowOpen = flows.has(key);
              return (
                <li key={key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex min-w-0 flex-1 items-center gap-3">
                      <Switch
                        aria-label={t("rules.enableN", { name: rule.name || rule.id })}
                        checked={rule.enabled}
                        disabled={toggling !== null}
                        onCheckedChange={(v) => void toggle(rule, v)}
                      />
                      <div className="grid min-w-0 gap-0.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span data-raw-value="true" className="truncate font-medium text-kumo-strong">
                            {rule.name || rule.id}
                          </span>
                          <Badge variant={rule.enabled ? "success" : "secondary"}>
                            {rule.enabled ? t("common.enabled") : t("common.disabled")}
                          </Badge>
                          {review && <Badge variant="warning">{t("step.review.badge")}</Badge>}
                        </span>
                        <span className="text-xs text-kumo-subtle">
                          {t("overview.ruleMeta", { proto: rule.proto.toUpperCase(), port: rule.local_port })}
                          {" · "}
                          <span data-raw-value="true">{dnatSummary(rule, t)}</span>
                          {" · "}
                          {t("rules.stepCount", { n: rule.steps.length })}
                        </span>
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-expanded={flowOpen}
                        onClick={() =>
                          setFlows((f) => {
                            const next = new Set(f);
                            if (flowOpen) next.delete(key);
                            else next.add(key);
                            return next;
                          })
                        }
                      >
                        {t("rules.flow")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={() => setEditing(rule)}>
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
                  {flowOpen && <RuleFlow rule={rule} live={status?.rules.find((r) => r.id === rule.id) ?? null} />}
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
          const target = deleteTarget;
          setDeleteTarget(null);
          if (target) void remove(target.rule);
        }}
      />
    </div>
  );
}
