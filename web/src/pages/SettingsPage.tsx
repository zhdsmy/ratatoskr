// The Settings tab: what every rule shares and few users need to change, and
// the key of the SSH steps.
import { useEffect, useMemo, useRef, useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../app/context";
import { Advanced } from "../components/Advanced";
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
  useErrorFocus,
  useIssueTexts,
} from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { differs, endpoint, fieldIssues, issuesUnder, STUN_PORT } from "../core/config";
import type { General, Issue, Rule, TrustDone, TrustProbe } from "../core/types";

const GENERAL_FIELDS = /^general\.(wan_interface|stun_servers(\.\d+)?|keepalive_hosts(\.\d+)?)$/;
/** `ssh_import` takes 1 byte to 16 KiB of key. */
const KEY_MAX = 16 * 1024;

/** Distinct STUN endpoints a list asks (net.rs `endpoint`): one host and port counts once. */
const distinct = (servers: string[]) => new Set(servers.map((s) => endpoint(s, STUN_PORT)).filter(Boolean)).size;

/** Rules that validation cannot cover: fewer than two servers to compare (session.rs `need`). */
function singleServer(rules: Rule[], general: General): Rule[] {
  return rules.filter((r) => distinct(r.stun_servers.length > 0 ? r.stun_servers : general.stun_servers) < 2);
}

function toBase64(bytes: Uint8Array): string {
  let text = "";
  for (const b of bytes) text += String.fromCharCode(b);
  return btoa(text);
}

/** What a list is for, then how to fill it in. */
function Lines({ first, second }: { first: string; second: string }) {
  return (
    <span className="grid gap-0.5">
      <span>{first}</span>
      <span>{second}</span>
    </span>
  );
}

function GeneralCard() {
  const { config, data, saveConfig, setDirty, t } = useApp();
  const [draft, setDraft] = useState<General | null>(config?.general ?? null);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [box, focusError] = useErrorFocus();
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
  const dirty = config !== null && draft !== null && differs(draft, config.general);
  useEffect(() => {
    setDirty("general", dirty);
    return () => setDirty("general", false);
  }, [dirty, setDirty]);
  if (!config || !draft || !data) return null;
  const set = (patch: Partial<General>) => setDraft({ ...draft, ...patch });
  const same = (a: string[], b: string[]) => a.join("\n") === b.join("\n");

  async function save() {
    if (!config || !draft) return;
    setSaving(true);
    const out = await saveConfig({ ...config, general: draft }, [], config);
    setSaving(false);
    if (out && !out.saved && !out.reason) {
      setIssues(out.issues);
      focusError();
    }
    if (out?.saved) setIssues([]);
  }
  const single = draft.validate ? singleServer(config.rules, draft) : [];
  const fewGlobal = draft.validate && distinct(draft.stun_servers) < 2;

  return (
    <div ref={box}>
    <SectionCard title={t("settings.general")} description={t("settings.generalDesc")}>
      <fieldset disabled={saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
      <TextField
        label={t("settings.wan")}
        className="@md:w-80"
        value={draft.wan_interface}
        errors={wanErr}
        mono
        placeholder={t("settings.wanAuto", { wan: (data.auto_wan ?? data.wan) || "—" })}
        description={t("settings.wanDesc")}
        onChange={(v) => set({ wan_interface: v.trim() })}
      />
      <ListField
        label={t("settings.stunServers")}
        value={draft.stun_servers}
        errors={srvErr}
        rows={8}
        description={<Lines first={t("settings.stunServersDesc")} second={t("field.serversDesc")} />}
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
        description={<Lines first={t("settings.keepaliveHostsDesc")} second={t("field.keepaliveDesc")} />}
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
      {(fewGlobal || single.length > 0) && (
        <Banner
          variant="alert"
          size="sm"
          title={t("settings.validateOne")}
          description={
            single.length > 0 ? (
              <span>
                {t("settings.validateOneRules")}
                <span data-raw-value="true">{single.map((r) => r.name || r.id).join(", ")}</span>
              </span>
            ) : (
              t("settings.validateOneDesc")
            )
          }
        />
      )}
      </fieldset>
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
    </div>
  );
}

function SshCard() {
  const { data, call, reload, notify, t, tError } = useApp();
  const [busy, setBusy] = useState<"gen" | "import" | "probe" | "trust" | null>(null);
  const [confirmAnchor, setConfirmAnchor] = useState<HTMLElement | null>(null);
  const [showImport, setShowImport] = useState(false);
  const [key, setKey] = useState("");
  // A chosen key file goes as bytes: a dropbear key is not text.
  const [file, setFile] = useState<{ name: string; b64: string } | null>(null);
  const [fileError, setFileError] = useState<string | null>(null);
  const [target, setTarget] = useState("");
  const [port, setPort] = useState(22);
  const [probe, setProbe] = useState<(TrustProbe & { target: string }) | null>(null);
  const [trusted, setTrusted] = useState<TrustDone | null>(null);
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

  const closeImport = () => {
    setShowImport(false);
    setKey("");
    setFile(null);
    setFileError(null);
  };

  async function importKey() {
    setBusy("import");
    try {
      await call("ssh_import", file ? { key_b64: file.b64 } : { key });
      closeImport();
      notify({ title: t("ssh.importedToast"), variant: "success" });
      await reload();
    } catch (e) {
      notify({ title: tError(e), variant: "error" });
    } finally {
      setBusy(null);
    }
  }

  async function pick(chosen: File) {
    setFileError(null);
    if (chosen.size === 0 || chosen.size > KEY_MAX) {
      setFile(null);
      setFileError(t("ssh.keyFileSize", { max: KEY_MAX / 1024 }));
      return;
    }
    const bytes = new Uint8Array(await chosen.arrayBuffer());
    setKey("");
    setFile({ name: chosen.name, b64: toBase64(bytes) });
  }

  const where = `${target.trim()}:${port}`;
  /** Step 1: read the host keys without trusting anything. */
  async function readKeys() {
    setBusy("probe");
    setProbe(null);
    setTrusted(null);
    setTrustError(null);
    try {
      const reply = await call<TrustProbe>("ssh_trust", { target: target.trim(), port }, { async: true, timeoutMs: 90_000 });
      setProbe({ ...reply, target: where });
    } catch (e) {
      setTrustError(tError(e));
    } finally {
      setBusy(null);
    }
  }

  /** Step 2: trust the key the user compared, then log in once. */
  async function trustKey(fingerprint: string) {
    setBusy("trust");
    setTrustError(null);
    try {
      const reply = await call<TrustDone>(
        "ssh_trust",
        { target: target.trim(), port, fingerprint },
        { async: true, timeoutMs: 90_000 },
      );
      setProbe(null);
      setTrusted(reply);
    } catch (e) {
      setTrustError(tError(e));
    } finally {
      setBusy(null);
    }
  }

  const targetOk = /^[A-Za-z0-9._-]+@[A-Za-z0-9.-]+$/.test(target.trim()) && !/^-|@-/.test(target.trim());
  const portOk = Number.isInteger(port) && port >= 1 && port <= 65535;
  // Keys read for another target never get trusted for this one.
  const shown = probe && probe.target === where ? probe : null;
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
          {file ? (
            <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span className="min-w-0 break-all text-kumo-default">
                {t("ssh.keyFile")}
                {t("punct.colon")}
                <span data-raw-value="true" className="font-mono">{file.name}</span>
              </span>
              <Button size="sm" variant="secondary" onClick={() => setFile(null)}>
                {t("ssh.keyFileClear")}
              </Button>
            </div>
          ) : (
            <TextAreaField
              label={t("ssh.privateKey")}
              value={key}
              rows={6}
              placeholder={t("ssh.privateKeyPlaceholder")}
              description={t("ssh.privateKeyDesc")}
              onChange={setKey}
            />
          )}
          {fileError && <span role="alert" className="text-xs text-kumo-danger">{fileError}</span>}
          <input
            ref={fileRef}
            type="file"
            className="hidden"
            onChange={(e) => {
              const chosen = e.target.files?.[0];
              e.target.value = "";
              if (chosen) void pick(chosen);
            }}
          />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button size="sm" variant="secondary" onClick={() => fileRef.current?.click()}>
              {t("lucky.chooseFile")}
            </Button>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="secondary" onClick={closeImport}>
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                loading={busy === "import"}
                disabled={busy !== null || (file === null && key.trim() === "")}
                onClick={() => void importKey()}
              >
                {t("ssh.importRun")}
              </Button>
            </div>
          </div>
        </div>
      )}

      {pubkey && (
        <div className="grid gap-3 border-t border-kumo-line pt-4">
          <div className="grid gap-0.5">
            <span className="text-sm font-medium text-kumo-strong">{t("ssh.trust")}</span>
            <span className="text-xs text-kumo-subtle">{t("ssh.trustDesc")}</span>
          </div>
          <div className="grid items-end gap-3 @lg:grid-cols-[minmax(0,1fr)_7rem_auto]">
            <TextField
              label={t("ssh.target")}
              value={target}
              mono
              placeholder="root@192.168.77.10"
              onChange={(v) => {
                setTarget(v);
                setTrusted(null);
              }}
            />
            <NumberField
              label={t("step.ssh.port")}
              min={1}
              max={65535}
              value={port}
              onChange={(p) => {
                setPort(p);
                setTrusted(null);
              }}
            />
            <Button
              variant="secondary"
              loading={busy === "probe"}
              disabled={busy !== null || !targetOk || !portOk}
              onClick={() => void readKeys()}
            >
              {t("ssh.readKeys")}
            </Button>
          </div>
          {trustError && <Banner variant="error" role="alert" size="sm" title={trustError} />}
          {shown && (
            <div className="grid gap-2 rounded-lg border border-kumo-line p-3">
              <span className="text-sm font-medium text-kumo-strong">
                {t("ssh.compareTitle", { host: `${shown.host}:${shown.port}` })}
              </span>
              <span className="text-xs text-kumo-subtle">{t("ssh.compareDesc")}</span>
              {shown.fingerprints.length === 0 && <span className="text-sm text-kumo-danger">{t("ssh.noHostKeys")}</span>}
              <ul className="grid gap-2">
                {shown.fingerprints.map((fp) => (
                  <li key={fp} className="flex flex-wrap items-center justify-between gap-2">
                    <code data-raw-value="true" className="min-w-0 font-mono text-xs break-all text-kumo-default">{fp}</code>
                    <Button
                      size="sm"
                      variant="primary"
                      loading={busy === "trust"}
                      disabled={busy !== null}
                      onClick={() => void trustKey(fp)}
                    >
                      {t("ssh.trustKey")}
                    </Button>
                  </li>
                ))}
              </ul>
              {shown.lines.length > 0 && (
                <Advanced title={t("ssh.hostLines")}>
                  <pre
                    data-raw-value="true"
                    className="max-h-60 overflow-auto rounded-lg border border-kumo-line bg-kumo-recessed p-3 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap text-kumo-default"
                  >
                    {shown.lines.join("\n")}
                  </pre>
                </Advanced>
              )}
            </div>
          )}
          {trusted && (
            <Banner
              variant={trusted.login ? "default" : "alert"}
              size="sm"
              title={t(trusted.login ? "ssh.trustedLogin" : "ssh.trustedNoLogin", { host: `${trusted.host}:${trusted.port}` })}
              description={
                <span className="grid gap-0.5">
                  <code data-raw-value="true" className="font-mono break-all">{trusted.fingerprint}</code>
                  {!trusted.login && trusted.error && (
                    <span data-raw-value="true" lang="zh-CN">{trusted.error}</span>
                  )}
                </span>
              }
            />
          )}
        </div>
      )}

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
