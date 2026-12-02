// Editor for one app connection (ui-rpc.md §8 `apps`). Saving submits the
// whole config; rules that reference a renamed connection follow it.
import { useMemo, useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { IssueList, NumberField, SecretField, TextField, useIssueTexts } from "../../components/Fields";
import {
  appSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  secretState,
  slugify,
  uniqueId,
} from "../../core/config";
import type { App, Config, Issue } from "../../core/types";
import { AppGuide, PermissionNote, type CheckState } from "./AppGuide";

const APP_FIELDS = /^(id|name|url|username|password|token|tls_name|fingerprint|interval)$/;

const URL_PLACEHOLDER: Record<App["type"], string> = {
  qbittorrent: "http://192.168.77.10:8080",
  plex: "http://192.168.77.10:32400",
  downloadstation: "https://192.168.77.10:5001",
};

/** `config` with app `from` renamed to `to` in every app action. */
function renameApp(config: Config, from: string, to: string): Config["rules"] {
  if (from === to) return config.rules;
  return config.rules.map((r) => ({
    ...r,
    actions: r.actions.map((a) => (a.type === "app" && a.app === from ? { ...a, app: to } : a)),
  }));
}

export function AppEditor({
  initial,
  index,
  onDone,
  check,
  onCheck,
}: {
  initial: App;
  /** Position in `config.apps`; the length for a new connection. */
  index: number;
  onDone: () => void;
  check?: CheckState;
  /** Runs `app_check` on the saved connection with this ID. */
  onCheck: (id: string) => void;
}) {
  const { config, data, savedSecrets, saveConfig, t } = useApp();
  const [draft, setDraft] = useState<App>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  const [checkAnchor, setCheckAnchor] = useState<HTMLElement | null>(null);
  const isNew = initial.$orig === undefined;
  const dirty = isNew || differs(draft, initial) || clear.size > 0;

  const map = useMemo(() => issuesUnder(issues, `apps.${index}`), [issues, index]);
  const others = issues.filter((i) => {
    const head = `apps.${index}.`;
    return !(i.path.startsWith(head) && APP_FIELDS.test(i.path.slice(head.length)));
  });
  const err = (f: string) => fieldIssues(map, f);
  const [ref] = appSecrets(draft);
  const secret = secretState(ref, savedSecrets, clear);
  const set = (patch: Partial<App>) => setDraft((d) => ({ ...d, ...patch }) as App);
  const taken = (config?.apps ?? []).filter((_, i) => i !== index).map((a) => a.id);
  const defaultInterval = data?.defaults.app_interval[draft.type] ?? 600;

  const e = {
    name: useIssueTexts(err("name")),
    id: useIssueTexts(err("id")),
    url: useIssueTexts(err("url")),
    username: useIssueTexts(err("username")),
    secret: useIssueTexts(err(ref.field)),
    tls_name: useIssueTexts(err("tls_name")),
    fingerprint: useIssueTexts(err("fingerprint")),
    interval: useIssueTexts(err("interval")),
  };

  async function save(next: App = draft): Promise<boolean> {
    if (!config) return false;
    setSaving(true);
    const apps = [...config.apps];
    if (isNew) apps.push(next);
    else apps[index] = next;
    const rules = isNew ? config.rules : renameApp(config, initial.id, next.id);
    const out = await saveConfig({ ...config, apps, rules }, clearList(clear, savedSecrets));
    setSaving(false);
    if (out && !out.saved) setIssues(out.issues);
    if (out?.saved) onDone();
    return out?.saved === true;
  }

  const plain = /^http:\/\//i.test(draft.url.trim());

  return (
    <div className="grid gap-4 border-t border-kumo-line pt-4">
      <div className="grid gap-4 @md:grid-cols-2">
        <TextField
          label={t("conn.name")}
          value={draft.name}
          errors={e.name}
          description={t("field.nameDesc")}
          onChange={(name) =>
            set(idTouched ? { name } : { name, id: uniqueId(slugify(name), taken, draft.id) })
          }
        />
        <TextField
          label={t("conn.id")}
          value={draft.id}
          errors={e.id}
          mono
          description={isNew ? t("field.idDesc") : t("conn.idChangeDesc")}
          onChange={(id) => {
            setIdTouched(true);
            set({ id });
          }}
        />
        <TextField
          label={t("conn.url")}
          value={draft.url}
          errors={e.url}
          mono
          inputMode="url"
          placeholder={URL_PLACEHOLDER[draft.type]}
          description={t("conn.urlDesc")}
          onChange={(url) => set({ url: url.trim() })}
        />
        <NumberField
          label={t("conn.interval")}
          value={draft.interval}
          errors={e.interval}
          description={t("conn.intervalDesc", { n: defaultInterval })}
          onChange={(interval) => set({ interval })}
        />

        {draft.type !== "plex" && (
          <TextField
            label={t("conn.username")}
            value={draft.username}
            errors={e.username}
            mono
            placeholder={draft.type === "qbittorrent" ? t("conn.qb.usernamePlaceholder") : undefined}
            description={draft.type === "downloadstation" ? t("conn.ds.usernameDesc") : undefined}
            onChange={(username) => set({ username: username.trim() })}
          />
        )}
        <SecretField
          label={draft.type === "plex" ? t("conn.plex.token") : t("conn.password")}
          value={draft.type === "plex" ? draft.token : draft.password}
          state={secret}
          errors={e.secret}
          description={draft.type === "plex" ? t("conn.plex.tokenDesc") : undefined}
          onChange={(v) => set({ [ref.field]: v } as Partial<App>)}
          onClear={() => {
            set({ [ref.field]: "" } as Partial<App>);
            setClear((c) => new Set([...c, ref.path]));
          }}
          onUndoClear={() =>
            setClear((c) => {
              const next = new Set(c);
              next.delete(ref.path);
              return next;
            })
          }
        />
        {draft.type === "downloadstation" && (
          <>
            <TextField
              label={t("conn.ds.tlsName")}
              value={draft.tls_name}
              errors={e.tls_name}
              mono
              placeholder="nas.example.com"
              description={t("conn.ds.tlsNameDesc")}
              onChange={(tls_name) => set({ tls_name: tls_name.trim() })}
            />
            <TextField
              label={t("conn.ds.fingerprint")}
              value={draft.fingerprint}
              errors={e.fingerprint}
              mono
              placeholder={t("common.optionalHint")}
              description={t("conn.ds.fingerprintDesc")}
              onChange={(fingerprint) => set({ fingerprint: fingerprint.trim().toLowerCase() })}
            />
          </>
        )}
      </div>

      {draft.type === "qbittorrent" && !draft.username && (
        <Banner variant="alert" title={t("conn.qb.whitelistTitle")} description={t("conn.qb.whitelistDesc")} />
      )}
      {draft.type === "downloadstation" && plain && (
        <Banner variant="alert" size="sm" title={t("conn.ds.plainHttp")} />
      )}
      {draft.type === "downloadstation" && !plain && !draft.tls_name && !draft.fingerprint && (
        <p className="text-xs text-kumo-subtle">{t("conn.ds.tlsEither")}</p>
      )}

      <PermissionNote type={draft.type} />
      <AppGuide
        app={draft}
        check={isNew ? undefined : check}
        trusting={saving}
        onTrust={(fingerprint) => {
          const next = { ...draft, fingerprint } as App;
          setDraft(next);
          void save(next).then((ok) => ok && onCheck(next.id));
        }}
      />

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="grid min-w-0 flex-1 gap-1">
          {issues.length > 0 && (
            <>
              <span role="alert" className="text-sm text-kumo-danger">{t("save.failed", { n: issues.length })}</span>
              <IssueList issues={others} />
            </>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="secondary" onClick={onDone}>
            {t("common.cancel")}
          </Button>
          <Button
            variant="secondary"
            loading={check?.running}
            disabled={saving || check?.running}
            onClick={(ev) => {
              if (dirty) setCheckAnchor(ev.currentTarget);
              else onCheck(draft.id);
            }}
          >
            {t("apps.check")}
          </Button>
          <Button variant="primary" loading={saving} disabled={saving || !dirty} onClick={() => void save()}>
            {t("common.save")}
          </Button>
        </div>
      </div>
      <ConfirmDialog
        open={checkAnchor !== null}
        anchor={checkAnchor}
        onOpenChange={(o) => {
          if (!o) setCheckAnchor(null);
        }}
        title={t("apps.saveFirst")}
        description={t("apps.saveFirstDesc")}
        confirmLabel={t("apps.saveAndCheck")}
        onConfirm={async () => {
          setCheckAnchor(null);
          const id = draft.id;
          if (await save()) onCheck(id);
        }}
      />
    </div>
  );
}
