// The Apps tab (PLAN §4.6): connections to qBittorrent, Plex and Download
// Station, with a setup guide, a read-only check and "create rule".
import { useRef, useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp } from "../app/context";
import { Ago, EmptyState } from "../components/Bits";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { IssueList } from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { appAuth, appRefs, newApp, ruleFromApp, stripMeta } from "../core/config";
import { formatTime } from "../core/format";
import { translateOr } from "../i18n";
import { RpcError } from "../core/rpc";
import { APP_TYPES, type App, type AppCheck, type AppType, type Issue, type LoadData, type PlexLinkReply, type PlexPin } from "../core/types";
import { AppEditor } from "./apps/AppEditor";
import { AppGuide, PermissionNote, permKey, type CheckState, type LinkState } from "./apps/AppGuide";
import { ReloadedNote } from "./rules/LuckyImport";

type Mode = "guide" | "edit";

export function AppsPage() {
  const {
    config,
    data,
    savedSecrets,
    status,
    lang,
    overlays,
    call,
    reload,
    saveConfig,
    openNewRule,
    confirmDiscard,
    notify,
    t,
    tError,
  } = useApp();
  const [addType, setAddType] = useState<AppType>("qbittorrent");
  const [newDraft, setNewDraft] = useState<App | null>(null);
  // Open cards by connection ID.
  const [modes, setModes] = useState<Record<string, Mode>>({});
  const [checks, setChecks] = useState<Record<string, CheckState>>({});
  const [links, setLinks] = useState<Record<string, LinkState>>({});
  const [trusting, setTrusting] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<{ app: App; anchor: HTMLElement; issues?: Issue[] } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const seq = useRef(0);

  if (!config) return null;
  const now = status?.now ?? Math.floor(Date.now() / 1000);
  /**
   * What a check or a link is bound to: the saved connection, its sign-in, and
   * the config version. After a save or a link, pass the data just read back:
   * this render's `data` is the old one.
   */
  const snapshotOf = (id: string, d: LoadData | null = data) => {
    const app = d?.config.apps.find((a) => a.id === id);
    if (!d || !app) return "";
    return `${d.config_version}|${appAuth(app, new Set(d.secrets))}|${JSON.stringify(stripMeta(app))}`;
  };
  /** The check of connection `id`, only while the connection is still as it was checked. */
  const checkOf = (id: string): CheckState | undefined => {
    const check = checks[id];
    return check && (check.running || check.snapshot === snapshotOf(id)) ? check : undefined;
  };
  const setMode = (app: App, mode: Mode | null) => {
    const id = app.id;
    // Leaving an editor with unsaved changes asks first.
    if (modes[id] === "edit" && !confirmDiscard([`app:${app.$key ?? app.id}`])) return;
    setModes((m) => {
      const next = { ...m };
      if (mode) next[id] = mode;
      else delete next[id];
      return next;
    });
  };
  const users = (id: string) => appRefs(config, id);

  async function runCheck(id: string, d: LoadData | null = data) {
    const mine = ++seq.current;
    const snapshot = snapshotOf(id, d);
    setModes((m) => (m[id] ? m : { ...m, [id]: "guide" }));
    setChecks((c) => ({ ...c, [id]: { ...c[id], seq: mine, snapshot, running: true } }));
    const done = (next: CheckState) => setChecks((c) => (c[id]?.seq === mine ? { ...c, [id]: next } : c));
    try {
      const result = await call<AppCheck>("app_check", { app: id }, { async: true, timeoutMs: 90_000 });
      done({ seq: mine, snapshot, running: false, result, time: Math.floor(Date.now() / 1000) });
      if (result.resumed) notify({ title: t("apps.check.resumed"), variant: "success" });
    } catch (err) {
      done({ seq: mine, snapshot, running: false, error: tError(err) });
    }
  }

  /** Links a Plex connection to the owner's account through plex.tv, then checks it. */
  async function runLink(id: string) {
    const mine = ++seq.current;
    const stop = new AbortController();
    // Only the newest link of a connection may change what the page shows.
    const update = (next: LinkState | null) =>
      setLinks((l) => {
        if (l[id] && l[id].seq !== mine) return l;
        const out = { ...l };
        if (next) out[id] = next;
        else delete out[id];
        return out;
      });
    const cancel = () => {
      stop.abort();
      update(null);
    };
    setModes((m) => (m[id] ? m : { ...m, [id]: "guide" }));
    setLinks((l) => ({ ...l, [id]: { seq: mine, running: true, cancel } }));
    try {
      // The code lives 15 minutes; the router gives up when it expires.
      const reply = await call<PlexLinkReply>("plex_link", { app: id }, {
        async: true,
        timeoutMs: 31 * 60_000,
        signal: stop.signal,
        onProgress: (pin) => update({ seq: mine, running: true, pin: pin as PlexPin, cancel }),
      });
      update(null);
      const reloaded = reply.reloaded;
      notify({
        title: t("apps.link.done"),
        variant: reloaded === undefined || reloaded === true ? "success" : "warning",
        description: reloaded === undefined || reloaded === true ? undefined : <ReloadedNote reloaded={reloaded} />,
      });
      const loaded = await reload();
      // A newer link or check of this connection owns the result now.
      if (loaded && seq.current === mine) void runCheck(id, loaded);
    } catch (err) {
      if (err instanceof RpcError && err.code === "aborted") return;
      update({ seq: mine, running: false, error: tError(err) });
    }
  }

  /** Saves `spki` as the pinned key of the saved connection the check ran on. */
  async function trust(id: string, spki: string) {
    if (!config) return;
    const check = checkOf(id);
    const app = config.apps.find((a) => a.id === id);
    if (!app || !check || check.running || check.snapshot !== snapshotOf(id)) {
      notify({ title: t("apps.trust.stale"), variant: "error" });
      return;
    }
    setTrusting(id);
    const apps = config.apps.map((a) => (a.$key === app.$key ? ({ ...a, fingerprint: spki } as App) : a));
    const out = await saveConfig({ ...config, apps }, [], config);
    setTrusting(null);
    if (out && !out.saved && !out.reason) notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
    if (out?.saved && out.data) void runCheck(id, out.data);
  }

  async function remove(target: { app: App; anchor: HTMLElement }) {
    if (!config) return;
    setDeleting(true);
    const out = await saveConfig({ ...config, apps: config.apps.filter((a) => a.$key !== target.app.$key) }, [], config);
    setDeleting(false);
    if (out && !out.saved && !out.reason) setDeleteTarget({ ...target, issues: out.issues });
    else setDeleteTarget(null);
  }

  return (
    <div className="grid gap-4">
      <SectionCard
        title={t("apps.title")}
        description={t("apps.desc")}
        action={
          <div className="flex flex-wrap items-center gap-2">
            <Select<AppType>
              aria-label={t("apps.type")}
              items={Object.fromEntries(APP_TYPES.map((a) => [a, translateOr(lang, "apps.type", a)])) as Record<AppType, string>}
              value={addType}
              modal={false}
              container={overlays}
              onValueChange={(v) => {
                if (v) setAddType(v);
              }}
            />
            <Button
              variant="secondary"
              disabled={newDraft !== null}
              onClick={() =>
                setNewDraft(newApp(addType, config.apps.map((a) => a.id), data?.defaults.app_interval[addType] ?? 600))
              }
            >
              {t("apps.add")}
            </Button>
          </div>
        }
      >
        {config.apps.length === 0 && !newDraft ? (
          <EmptyState title={t("apps.empty")} description={t("apps.emptyDesc")} />
        ) : (
          <ul className="grid gap-3">
            {config.apps.map((app, i) => {
              const mode = modes[app.id];
              const live = status?.apps?.find((s) => s.id === app.id);
              const check = checkOf(app.id);
              const link = links[app.id];
              const used = users(app.id);
              // A link in progress shows its step before the device key is saved.
              const auth = link ? "plex_tv" : appAuth(app, savedSecrets);
              const name = app.name || app.id;
              const typeLabel = translateOr(lang, "apps.type", app.type);
              return (
                <li key={app.$key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  {/* Actions keep one place: their own row, or a fixed column on a wide page. */}
                  <div className="grid gap-3 @3xl:grid-cols-[minmax(0,1fr)_auto] @3xl:items-start">
                    <div className="grid min-w-0 gap-0.5">
                      <span className="flex flex-wrap items-center gap-2">
                        <span data-raw-value="true" className="min-w-0 font-medium break-words text-kumo-strong">
                          {name}
                        </span>
                        {name.toLowerCase() !== typeLabel.toLowerCase() && (
                          <Badge variant="outline" className="border-kumo-line">
                            {typeLabel}
                          </Badge>
                        )}
                        {live?.paused && <Badge variant="warning">{t("apps.paused")}</Badge>}
                        {live && !live.paused && live.checked > 0 && (
                          <Badge variant={live.error ? "error" : "success"}>
                            {live.error ? t("apps.syncBad") : t("apps.syncOk")}
                          </Badge>
                        )}
                      </span>
                      <span className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-kumo-subtle">
                        <span data-raw-value="true" className="font-mono">{app.id}</span>
                        <span data-raw-value="true" className="min-w-0 font-mono break-all">{app.url}</span>
                        <span>
                          {app.interval > 0
                            ? t("apps.every", { n: Math.max(1, Math.round(app.interval / 60)) })
                            : t("apps.reconcileOff")}
                        </span>
                        <span className="min-w-0 break-words">
                          {used.length > 0
                            ? t("apps.usedBy", { name: [...new Set(used.map((r) => r.ruleName))].join(", ") })
                            : t("apps.unused")}
                        </span>
                      </span>
                      {live && live.checked > 0 && (
                        <span className="text-xs text-kumo-subtle">
                          {t("apps.lastCheck")} <Ago secs={live.checked} now={now} />
                          {" · "}
                          {live.port !== null ? t("apps.check.port", { port: live.port }) : t("apps.check.noPort")}
                          {live.source && <> · {translateOr(lang, "apps.source", live.source)}</>}
                        </span>
                      )}
                      {live && (live.tcp_checked ?? 0) > 0 && live.tcp_ok !== null && live.tcp_ok !== undefined && (
                        <span className="text-xs text-kumo-subtle">
                          {t(live.tcp_ok ? "apps.tcpOk" : "apps.tcpBad")} <Ago secs={live.tcp_checked ?? 0} now={now} />
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-2 @3xl:justify-end">
                      <Button
                        size="sm"
                        variant="secondary"
                        loading={check?.running}
                        disabled={check?.running || mode === "edit"}
                        onClick={() => void runCheck(app.id)}
                      >
                        {t("apps.check")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={() => openNewRule(ruleFromApp(config, app))}>
                        {t("apps.createRule")}
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-expanded={mode === "edit"}
                        onClick={() => setMode(app, mode === "edit" ? null : "edit")}
                      >
                        {mode === "edit" ? t("common.collapse") : t("common.edit")}
                      </Button>
                      <Button size="sm" variant="secondary" onClick={(e) => setDeleteTarget({ app, anchor: e.currentTarget })}>
                        {t("common.delete")}
                      </Button>
                    </div>
                  </div>
                  {live?.paused && (
                    <Banner
                      variant="alert"
                      size="sm"
                      title={t("apps.pausedTitle", { time: formatTime(live.since) })}
                      description={<span data-raw-value="true">{live.reason}</span>}
                    />
                  )}
                  {live && !live.paused && live.error && (
                    <Banner variant="error" size="sm" description={<span data-raw-value="true">{live.error}</span>} />
                  )}
                  {mode === "edit" && (
                    <AppEditor
                      initial={app}
                      index={i}
                      onDone={() =>
                        setModes((m) => {
                          const next = { ...m };
                          delete next[app.id];
                          return next;
                        })
                      }
                      check={check}
                      onCheck={(id, d) => void runCheck(id, d)}
                      onTrust={(spki) => void trust(app.id, spki)}
                      trusting={trusting === app.id}
                      link={link}
                      onLink={(id) => void runLink(id)}
                    />
                  )}
                  {mode === "guide" && (
                    <div className="grid gap-4 border-t border-kumo-line pt-4">
                      <PermissionNote type={app.type} auth={auth} />
                      <AppGuide
                        app={app}
                        auth={auth}
                        check={check}
                        link={link}
                        linked={savedSecrets.has(`apps/${app.id}/device_key`)}
                        onLink={() => void runLink(app.id)}
                        trusting={trusting === app.id}
                        onTrust={(spki) => void trust(app.id, spki)}
                      />
                      <div className="flex justify-end">
                        <Button size="sm" variant="secondary" onClick={() => setMode(app, null)}>
                          {t("common.collapse")}
                        </Button>
                      </div>
                    </div>
                  )}
                </li>
              );
            })}
            {newDraft && (
              <li className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                <span className="flex flex-wrap items-center gap-2">
                  <span className="font-medium text-kumo-strong">{t("apps.new")}</span>
                  <Badge variant="outline" className="border-kumo-line">
                    {translateOr(lang, "apps.type", newDraft.type)}
                  </Badge>
                </span>
                <AppEditor
                  key={newDraft.$key}
                  initial={newDraft}
                  index={config.apps.length}
                  onDone={() => setNewDraft(null)}
                  onCheck={(id, d) => void runCheck(id, d)}
                  onTrust={() => undefined}
                  trusting={false}
                  onLink={(id) => void runLink(id)}
                />
              </li>
            )}
          </ul>
        )}
      </SectionCard>
      <ConfirmDialog
        open={deleteTarget !== null}
        anchor={deleteTarget?.anchor ?? null}
        onOpenChange={(o) => {
          if (!o) setDeleteTarget(null);
        }}
        title={t("apps.deleteConfirm", { name: deleteTarget?.app.name || deleteTarget?.app.id || "" })}
        description={t("apps.deleteConfirmDesc")}
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        confirmDisabled={deleteTarget !== null && users(deleteTarget.app.id).length > 0}
        confirmLoading={deleting}
        onConfirm={() => {
          if (deleteTarget) void remove(deleteTarget);
        }}
      >
        {deleteTarget && users(deleteTarget.app.id).length > 0 && (
          <div className="grid gap-1 text-xs">
            <span className="text-kumo-danger">{t("apps.deleteUsed", { n: users(deleteTarget.app.id).length })}</span>
            <ul className="grid max-h-40 gap-0.5 overflow-y-auto text-kumo-danger">
              {users(deleteTarget.app.id).map((r) => (
                <li key={`${r.rule}/${r.step}`}>
                  <span data-raw-value="true">{r.ruleName}</span>
                  {" · "}
                  <span data-raw-value="true" className="font-mono">{r.step}</span>
                  {r.state !== "enabled" && <> · {t(`ref.state.${r.state}`)}</>}
                </li>
              ))}
            </ul>
          </div>
        )}
        {deleteTarget?.issues && deleteTarget.issues.length > 0 && <IssueList issues={deleteTarget.issues} />}
        {deleteTarget && (
          <div className="grid gap-1 text-xs text-kumo-subtle">
            <span className="font-medium text-kumo-strong">{t("apps.revokeTitle")}</span>
            <span>{t(permKey(deleteTarget.app.type, appAuth(deleteTarget.app, savedSecrets), "revoke"))}</span>
          </div>
        )}
      </ConfirmDialog>
    </div>
  );
}
