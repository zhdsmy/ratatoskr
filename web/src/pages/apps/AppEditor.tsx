// Editor for one app connection (ui-rpc.md §8 `apps`). Saving submits the
// whole config; rules that reference a renamed connection follow it.
import { useEffect, useMemo, useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp, type AppContextValue } from "../../app/context";
import { Advanced } from "../../components/Advanced";
import { ConfirmDialog } from "../../components/ConfirmDialog";
import { IssueList, NumberField, SecretField, SelectField, TextField, useErrorFocus, useIssueTexts } from "../../components/Fields";
import {
  APP_AUTHS,
  appAuth,
  appField,
  appSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  secretState,
  slugify,
  uniqueId,
  withAuth,
  type AppAuth,
  type SecretRef,
} from "../../core/config";
import type { App, Config, Issue, LoadData } from "../../core/types";
import { AppGuide, PermissionNote, type CheckState, type LinkState } from "./AppGuide";

const APP_FIELDS = /^(id|name|url|api_key|username|password|token|tls_name|fingerprint|interval)$/;

const URL_EXAMPLE: Record<App["type"], string> = {
  qbittorrent: "http://192.168.77.10:8080",
  plex: "http://192.168.77.10:32400",
  downloadstation: "https://192.168.77.10:5001",
};

/** `config` with app `from` renamed to `to` in every app step. */
function renameApp(config: Config, from: string, to: string): Config["rules"] {
  if (from === to) return config.rules;
  return config.rules.map((r) => ({
    ...r,
    steps: r.steps.map((a) => (a.type === "app" && a.app === from ? { ...a, app: to } : a)),
  }));
}

/** How often the app's port is compared with the public one. */
export const intervalText = (secs: number, t: AppContextValue["t"]) =>
  secs > 0 ? t("apps.every", { n: Math.max(1, Math.round(secs / 60)) }) : t("apps.reconcileOff");

export function AppEditor({
  initial,
  index,
  guided = false,
  onDone,
  check,
  onCheck,
  onTrust,
  trusting,
  link,
  onLink,
}: {
  initial: App;
  /** Position in `config.apps`; the length for a new connection. */
  index: number;
  /** A screen of the add wizard: leaving is a step back, and every save goes on to the check. */
  guided?: boolean;
  /** The editor is finished: saved, or left. A new connection is checked or linked right after `saved`. */
  onDone: (saved: boolean) => void;
  check?: CheckState;
  /** Runs `app_check` on the saved connection with this ID; `data` is the config a save just read back. */
  onCheck: (id: string, data?: LoadData) => void;
  /** Pins the key the check of the saved connection found. */
  onTrust: (spki: string) => void;
  trusting: boolean;
  link?: LinkState;
  /** Runs `plex_link` on the saved connection with this ID. */
  onLink: (id: string) => void;
}) {
  const { config, data, savedSecrets, saveConfig, setDirty, confirmDiscard, t } = useApp();
  const [box, focusError] = useErrorFocus();
  const [draft, setDraft] = useState<App>(initial);
  const [idTouched, setIdTouched] = useState(initial.$orig !== undefined);
  const [clear, setClear] = useState<Set<string>>(() => new Set());
  const [issues, setIssues] = useState<Issue[]>([]);
  const [saving, setSaving] = useState(false);
  // "Save first" before a check or a link of unsaved changes.
  const [pending, setPending] = useState<{ anchor: HTMLElement; linking: boolean } | null>(null);
  const initialAuth = appAuth(initial, savedSecrets);
  const [auth, setAuth] = useState<AppAuth>(initialAuth);
  const isNew = initial.$orig === undefined;
  const dirty = isNew || differs(draft, initial) || clear.size > 0 || auth !== initialAuth;
  // Whatever takes the wizard's place asks about "add-wizard".
  const dirtyId = guided ? "add-wizard" : `app:${initial.$key ?? initial.id}`;
  useEffect(() => {
    setDirty(dirtyId, dirty);
    return () => setDirty(dirtyId, false);
  }, [dirty, dirtyId, setDirty]);

  const map = useMemo(() => issuesUnder(issues, `apps.${index}`), [issues, index]);
  const others = issues.filter((i) => {
    const head = `apps.${index}.`;
    return !(i.path.startsWith(head) && APP_FIELDS.test(i.path.slice(head.length)));
  });
  const err = (f: string) => fieldIssues(map, f);
  const refs = appSecrets(draft);
  const set = (patch: Partial<App>) => setDraft((d) => ({ ...d, ...patch }) as App);
  const taken = (config?.apps ?? []).filter((_, i) => i !== index).map((a) => a.id);
  const defaultInterval = data?.defaults.app_interval[draft.type] ?? 600;

  const e = {
    name: useIssueTexts(err("name")),
    id: useIssueTexts(err("id")),
    url: useIssueTexts(err("url")),
    username: useIssueTexts(err("username")),
    api_key: useIssueTexts(err("api_key")),
    password: useIssueTexts(err("password")),
    token: useIssueTexts(err("token")),
    tls_name: useIssueTexts(err("tls_name")),
    fingerprint: useIssueTexts(err("fingerprint")),
    interval: useIssueTexts(err("interval")),
  };

  const secretSaved = (field: string) => {
    const ref = refs.find((r) => r.field === field);
    return ref !== undefined && secretState(ref, savedSecrets, clear) === "saved";
  };
  // A new plex.tv sign-in is linked right after saving.
  const linked = !isNew && secretSaved("device_key");
  const linkOnSave = auth === "plex_tv" && !linked;

  /**
   * Fields the chosen method needs. The backend reads an empty one as
   * another method, so they are checked here. A plex.tv link is made after
   * saving and needs nothing.
   */
  function missing(next: App): Issue[] {
    const at = `apps.${index}`;
    const need = (field: string): Issue[] => [{ path: `${at}.${field}`, code: "required" }];
    if (next.type === "qbittorrent") {
      if (auth === "api_key" && !next.api_key && !secretSaved("api_key")) return need("api_key");
      if (auth === "login" && !next.username) return need("username");
    }
    if (next.type === "plex" && auth === "token" && !next.token && !secretSaved("token")) return need("token");
    return [];
  }

  /** The config read back after the save; null when it did not save or could not read back. */
  async function save(): Promise<LoadData | null> {
    if (!config) return null;
    const local = missing(draft);
    if (local.length > 0) {
      setIssues(local);
      focusError();
      return null;
    }
    const [next, drop] = withAuth(draft, auth, clear);
    setSaving(true);
    const apps = [...config.apps];
    if (isNew) apps.push(next);
    else apps[index] = next;
    const rules = isNew ? config.rules : renameApp(config, initial.id, next.id);
    const out = await saveConfig({ ...config, apps, rules }, clearList(drop, savedSecrets), config);
    setSaving(false);
    if (out && !out.saved && !out.reason) {
      setIssues(out.issues);
      focusError();
    }
    if (!out?.saved || !out.data) return null;
    setDirty(dirtyId, false);
    onDone(true);
    return out.data;
  }

  function secretField(ref: SecretRef, label: string, errors: string[], description?: string) {
    return (
      <SecretField
        label={label}
        value={appField(draft, ref.field)}
        state={secretState(ref, savedSecrets, clear)}
        errors={errors}
        description={description}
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
    );
  }

  return (
    <div ref={box} className="grid gap-4 border-t border-kumo-line pt-4">
      <fieldset disabled={saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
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
          label={t("conn.url")}
          value={draft.url}
          errors={e.url}
          mono
          inputMode="url"
          description={t("conn.urlDesc", { example: URL_EXAMPLE[draft.type] })}
          onChange={(url) => set({ url: url.trim() })}
        />
        {draft.type !== "downloadstation" && (
          <SelectField<AppAuth>
            label={t("conn.auth")}
            value={auth}
            items={Object.fromEntries(APP_AUTHS[draft.type].map((m) => [m, t(`conn.auth.${m}`)])) as Record<AppAuth, string>}
            onChange={(next) => {
              setAuth(next);
              setIssues([]);
            }}
          />
        )}
        {draft.type === "qbittorrent" && auth === "api_key" &&
          secretField(refs[0], t("conn.qb.apiKey"), e.api_key, t("conn.qb.apiKeyDesc"))}
        {(draft.type === "downloadstation" || (draft.type === "qbittorrent" && auth === "login")) && (
          <TextField
            label={t("conn.username")}
            value={draft.username}
            errors={e.username}
            mono
            description={draft.type === "downloadstation" ? t("conn.ds.usernameDesc") : undefined}
            onChange={(username) => set({ username: username.trim() })}
          />
        )}
        {(draft.type === "downloadstation" || auth === "login") &&
          secretField(refs[refs.length - 1], t("conn.password"), e.password)}
        {draft.type === "plex" && auth === "token" &&
          secretField(refs[0], t("conn.plex.token"), e.token, t("conn.plex.tokenDesc"))}
      </div>

      {draft.type === "qbittorrent" && auth === "whitelist" && (
        <Banner variant="alert" size="sm" title={t("conn.qb.whitelist")} />
      )}
      {draft.type === "downloadstation" && /^http:\/\//i.test(draft.url.trim()) && (
        <Banner variant="alert" size="sm" title={t("conn.ds.plainHttp")} />
      )}

      <Advanced
        title={t("common.advanced")}
        summary={`${t("conn.id")} ${draft.id} · ${intervalText(draft.interval, t)}`}
        forceOpen={[e.id, e.interval, e.tls_name, e.fingerprint].some((x) => x.length > 0) || Number.isNaN(draft.interval)}
      >
        <div className="grid gap-4 @md:grid-cols-2">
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
          <NumberField
            label={t("conn.interval")}
            min={0}
            max={86400}
            value={draft.interval}
            errors={e.interval}
            description={t("conn.intervalDesc", { n: defaultInterval })}
            onChange={(interval) => set({ interval })}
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
      </Advanced>
      </fieldset>

      <PermissionNote type={draft.type} auth={auth} />
      {/* A check belongs to the saved connection: any edit hides it, so its key is never pinned on new settings. */}
      <AppGuide
        app={draft}
        auth={auth}
        check={dirty ? undefined : check}
        link={link}
        linked={auth === "plex_tv" && linked}
        onLink={(anchor) => {
          if (dirty) setPending({ anchor, linking: true });
          else onLink(draft.id);
        }}
        trusting={trusting}
        onTrust={(spki) => {
          // Saved at once, on its own: the next save of this form must keep it.
          set({ fingerprint: spki });
          onTrust(spki);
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
          <Button
            variant="secondary"
            onClick={() => {
              if (dirty && !isNew && !confirmDiscard([dirtyId])) return;
              setDirty(dirtyId, false);
              onDone(false);
            }}
          >
            {t(guided ? "common.back" : "common.cancel")}
          </Button>
          {!isNew && (
            <Button
              variant="secondary"
              loading={check?.running}
              disabled={saving || check?.running}
              onClick={(ev) => {
                if (dirty) setPending({ anchor: ev.currentTarget, linking: false });
                else onCheck(draft.id);
              }}
            >
              {t("apps.check")}
            </Button>
          )}
          <Button
            variant="primary"
            loading={saving}
            disabled={saving || !dirty}
            onClick={async () => {
              const id = draft.id;
              const saved = await save();
              if (!saved) return;
              if (linkOnSave) onLink(id);
              else if (isNew || guided) onCheck(id, saved);
            }}
          >
            {t(linkOnSave ? "apps.saveAndLink" : isNew || guided ? "apps.saveAndCheck" : "common.save")}
          </Button>
        </div>
      </div>
      <ConfirmDialog
        open={pending !== null}
        anchor={pending?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setPending(null);
        }}
        title={t(pending?.linking ? "apps.saveFirstLink" : "apps.saveFirst")}
        description={t("apps.saveFirstDesc")}
        confirmLabel={t(pending?.linking ? "apps.saveAndLink" : "apps.saveAndCheck")}
        onConfirm={async () => {
          setPending(null);
          const id = draft.id;
          const saved = await save();
          if (!saved) return;
          if (pending?.linking) onLink(id);
          else onCheck(id, saved);
        }}
      />
    </div>
  );
}
