import { useEffect, useMemo, useRef, useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../app/context";
import { RestartHint } from "../components/Bits";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { CopyField } from "../components/CopyInline";
import {
  IssueList,
  ListField,
  NumberField,
  SwitchRow,
  TextAreaField,
  TextField,
  useIssueTexts,
} from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { differs, fieldIssues, issuesUnder } from "../core/config";
import type { General, Issue } from "../core/types";

const GENERAL_FIELDS = /^general\.(wan_interface|stun_servers(\.\d+)?|keepalive_hosts(\.\d+)?)$/;

function GeneralCard() {
  const { config, data, saveConfig, t } = useApp();
  const [draft, setDraft] = useState<General | null>(config?.general ?? null);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const base = config?.general ?? null;

  // Follow reloads while there is nothing unsaved.
  const lastBase = useRef(base);
  useEffect(() => {
    if (base && (!draft || !differs(draft, lastBase.current))) setDraft(base);
    lastBase.current = base;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [base]);

  const map = useMemo(() => issuesUnder(issues, "general"), [issues]);
  const wanErr = useIssueTexts(fieldIssues(map, "wan_interface"));
  const srvErr = useIssueTexts(fieldIssues(map, "stun_servers"));
  const hostErr = useIssueTexts(fieldIssues(map, "keepalive_hosts"));
  if (!config || !draft || !data) return null;
  const dirty = differs(draft, config.general);
  const set = (patch: Partial<General>) => setDraft({ ...draft, ...patch });
  const same = (a: string[], b: string[]) => a.join("\n") === b.join("\n");

  async function save() {
    if (!config || !draft) return;
    setSaving(true);
    const out = await saveConfig({ ...config, general: draft }, []);
    setSaving(false);
    if (out && !out.saved) setIssues(out.issues);
    if (out?.saved) setIssues([]);
  }

  return (
    <SectionCard title={t("settings.general")} description={t("settings.generalDesc")}>
      <TextField
        label={t("settings.wan")}
        className="@md:w-80"
        value={draft.wan_interface}
        errors={wanErr}
        mono
        placeholder={t("settings.wanAuto", { wan: data.wan || "—" })}
        description={t("settings.wanDesc")}
        onChange={(v) => set({ wan_interface: v.trim() })}
      />
      <ListField
        label={t("settings.stunServers")}
        value={draft.stun_servers}
        errors={srvErr}
        rows={8}
        description={t("field.serversDesc")}
        action={
          <Button
            size="sm"
            variant="secondary"
            disabled={same(draft.stun_servers, data.defaults.stun_servers)}
            onClick={() => set({ stun_servers: [...data.defaults.stun_servers] })}
          >
            {t("settings.resetDefaults")}
          </Button>
        }
        onChange={(stun_servers) => set({ stun_servers })}
      />
      <ListField
        label={t("settings.keepaliveHosts")}
        value={draft.keepalive_hosts}
        errors={hostErr}
        rows={3}
        description={t("field.keepaliveDesc")}
        action={
          <Button
            size="sm"
            variant="secondary"
            disabled={same(draft.keepalive_hosts, data.defaults.keepalive_hosts)}
            onClick={() => set({ keepalive_hosts: [...data.defaults.keepalive_hosts] })}
          >
            {t("settings.resetDefaults")}
          </Button>
        }
        onChange={(keepalive_hosts) => set({ keepalive_hosts })}
      />
      <SwitchRow
        label={t("settings.validate")}
        description={t("settings.validateDesc")}
        checked={draft.validate}
        onChange={(validate) => set({ validate })}
      />
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-kumo-line pt-4">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 && (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={issues.filter((i) => !GENERAL_FIELDS.test(i.path))} />
            </>
          )}
          <RestartHint after={{ ...config, general: draft }} />
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {dirty && (
            <Button variant="secondary" onClick={() => { setDraft(config.general); setIssues([]); }}>
              {t("common.reset")}
            </Button>
          )}
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>
    </SectionCard>
  );
}

function SshCard() {
  const { data, call, reload, notify, t, tError } = useApp();
  const [busy, setBusy] = useState<"gen" | "import" | "trust" | null>(null);
  const [confirmAnchor, setConfirmAnchor] = useState<HTMLElement | null>(null);
  const [showImport, setShowImport] = useState(false);
  const [key, setKey] = useState("");
  const [target, setTarget] = useState("");
  const [port, setPort] = useState(22);
  const [trustLines, setTrustLines] = useState<string[] | null>(null);
  const [trustError, setTrustError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const pubkey = data?.ssh_pubkey ?? null;

  async function keygen(force: boolean) {
    setBusy("gen");
    try {
      await call("ssh_keygen", { force });
      notify({ title: t("ssh.generated"), variant: "success" });
      await reload();
    } catch (e) {
      notify({ title: tError(e), variant: "error" });
    } finally {
      setBusy(null);
    }
  }

  async function importKey() {
    setBusy("import");
    try {
      await call("ssh_import", { key });
      setKey("");
      setShowImport(false);
      notify({ title: t("ssh.importedToast"), variant: "success" });
      await reload();
    } catch (e) {
      notify({ title: tError(e), variant: "error" });
    } finally {
      setBusy(null);
    }
  }

  async function trust() {
    setBusy("trust");
    setTrustLines(null);
    setTrustError(null);
    try {
      const reply = await call<{ lines: string[] }>("ssh_trust", { target: target.trim(), port }, { async: true, timeoutMs: 90_000 });
      setTrustLines(reply.lines);
    } catch (e) {
      setTrustError(tError(e));
    } finally {
      setBusy(null);
    }
  }

  const targetOk = /^[A-Za-z0-9._-]+@[A-Za-z0-9.-]+$/.test(target.trim());
  return (
    <SectionCard
      title={t("ssh.title")}
      description={t("ssh.desc")}
      action={
        <>
          <Button
            variant={pubkey ? "secondary" : "primary"}
            loading={busy === "gen"}
            disabled={busy !== null}
            onClick={(e) => (pubkey ? setConfirmAnchor(e.currentTarget) : void keygen(false))}
          >
            {pubkey ? t("ssh.regenerate") : t("ssh.generate")}
          </Button>
          {!showImport && (
            <Button variant="secondary" disabled={busy !== null} onClick={() => setShowImport(true)}>
              {t("ssh.import")}
            </Button>
          )}
        </>
      }
    >
      <div className="grid gap-1.5">
        <span className="text-sm font-medium text-kumo-strong">{t("ssh.pubkey")}</span>
        {pubkey ? (
          <>
            <CopyField text={pubkey} />
            <span className="text-xs text-kumo-subtle">{t("ssh.pubkeyDesc")}</span>
          </>
        ) : (
          <span className="text-sm text-kumo-subtle">{t("ssh.noKey")}</span>
        )}
      </div>

      {showImport && (
        <div className="grid gap-2 rounded-lg border border-kumo-line p-3">
          <TextAreaField
            label={t("ssh.privateKey")}
            value={key}
            rows={6}
            placeholder={t("ssh.privateKeyPlaceholder")}
            description={t("ssh.privateKeyDesc")}
            onChange={setKey}
          />
          <input
            ref={fileRef}
            type="file"
            className="hidden"
            onChange={async (e) => {
              const file = e.target.files?.[0];
              if (file) setKey(await file.text());
              e.target.value = "";
            }}
          />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button size="sm" variant="secondary" onClick={() => fileRef.current?.click()}>
              {t("lucky.chooseFile")}
            </Button>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="secondary" onClick={() => { setShowImport(false); setKey(""); }}>
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                loading={busy === "import"}
                disabled={busy !== null || key.trim() === ""}
                onClick={() => void importKey()}
              >
                {t("ssh.importRun")}
              </Button>
            </div>
          </div>
        </div>
      )}

      <div className="grid gap-3 border-t border-kumo-line pt-4">
        <div className="grid gap-0.5">
          <span className="text-sm font-medium text-kumo-strong">{t("ssh.trust")}</span>
          <span className="text-xs text-kumo-subtle">{t("ssh.trustDesc")}</span>
        </div>
        <div className="grid items-start gap-3 @lg:grid-cols-[minmax(0,1fr)_7rem_auto]">
          <TextField
            label={t("ssh.target")}
            value={target}
            mono
            placeholder="root@192.168.77.10"
            onChange={setTarget}
          />
          <NumberField label={t("action.ssh.port")} value={port} onChange={(p) => setPort(Math.min(p, 65535))} />
          <div className="grid gap-1.5 @lg:pt-6.5">
            <Button
              variant="primary"
              loading={busy === "trust"}
              disabled={busy !== null || !pubkey || !targetOk || port === 0}
              onClick={() => void trust()}
            >
              {t("ssh.trustRun")}
            </Button>
          </div>
        </div>
        {!pubkey && <p className="text-xs text-kumo-subtle">{t("ssh.trustNeedsKey")}</p>}
        {trustError && <Banner variant="error" role="alert" size="sm" title={trustError} />}
        {trustLines && (
          <pre
            data-raw-value="true"
            className="max-h-60 overflow-auto rounded-lg border border-kumo-line bg-kumo-recessed p-3 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap text-kumo-default"
          >
            {trustLines.join("\n")}
          </pre>
        )}
      </div>

      <ConfirmDialog
        open={confirmAnchor !== null}
        anchor={confirmAnchor}
        onOpenChange={(o) => {
          if (!o) setConfirmAnchor(null);
        }}
        title={t("ssh.regenerateConfirm")}
        description={t("ssh.regenerateConfirmDesc")}
        confirmLabel={t("ssh.regenerate")}
        confirmVariant="destructive"
        onConfirm={() => {
          setConfirmAnchor(null);
          void keygen(true);
        }}
      />
    </SectionCard>
  );
}

export function SettingsPage() {
  return (
    <div className="grid gap-4">
      <GeneralCard />
      <SshCard />
    </div>
  );
}
