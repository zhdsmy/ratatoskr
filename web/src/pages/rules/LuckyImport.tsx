// Import of Lucky STUN rules (ui-rpc.md `import_lucky`), opened from the add
// wizard, and the note that says whether the daemon picked a write up.
import { useId, useRef, useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Input } from "@cloudflare/kumo/components/input";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { useApp } from "../../app/context";
import { CHECKBOX_RING } from "../../components/checkbox";
import { Field, TextAreaField, TextField } from "../../components/Fields";
import { RpcError } from "../../core/rpc";
import type { LuckyImportReply } from "../../core/types";
import { hasKey } from "../../i18n";
import { LastRow, Screen } from "./AddScreen";

export function LuckyImport({ onBack, onClose }: { onBack: () => void; onClose: () => void }) {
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
    <Screen title={t("lucky.open")} description={t("lucky.desc")} leave="common.close" onCancel={onClose}>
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
            <span className="font-medium text-kumo-strong">{t("lucky.imported", { n: result.imported.length })}</span>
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
      <LastRow onBack={onBack}>
        <Button variant="primary" loading={running} disabled={running || !ready} onClick={() => void run()}>
          {t("lucky.run")}
        </Button>
      </LastRow>
    </Screen>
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
        // The page's own text for a code it knows; the backend's Chinese only without one.
        reloaded.code && hasKey(`err.${reloaded.code}`) ? (
          tError(new RpcError(reloaded.code))
        ) : (
          <span data-raw-value="true" lang="zh-CN">
            {reloaded.error || tError(new RpcError(reloaded.code ?? "unknown"))}
          </span>
        )
      }
    />
  );
}
