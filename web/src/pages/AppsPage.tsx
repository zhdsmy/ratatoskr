// The Apps tab (PLAN §4.6): connections to qBittorrent, Plex and Download
// Station, with a setup guide, a read-only check and "create rule".
import { useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Empty } from "@cloudflare/kumo/components/empty";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp } from "../app/context";
import { Ago } from "../components/Bits";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { SectionCard } from "../components/SectionCard";
import { appAuth, newApp, ruleFromApp } from "../core/config";
import { formatTime } from "../core/format";
import { translateOr } from "../i18n";
import { RpcError } from "../core/rpc";
import { APP_TYPES, type App, type AppCheck, type AppType, type PlexPin } from "../core/types";
import { AppEditor } from "./apps/AppEditor";
import { AppGuide, PermissionNote, permKey, type CheckState, type LinkState } from "./apps/AppGuide";

type Mode = "guide" | "edit";

export function AppsPage() {
  const { config, data, status, lang, overlays, savedSecrets, call, reload, saveConfig, openNewRule, notify, t, tError } =
    useApp();
  const [addType, setAddType] = useState<AppType>("qbittorrent");
  const [newDraft, setNewDraft] = useState<App | null>(null);
  // Open cards by connection ID.
  const [modes, setModes] = useState<Record<string, Mode>>({});
  const [checks, setChecks] = useState<Record<string, CheckState>>({});
  const [links, setLinks] = useState<Record<string, LinkState>>({});
  const [trusting, setTrusting] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<{ app: App; anchor: HTMLElement } | null>(null);

  if (!config) return null;
  const now = status?.now ?? Math.floor(Date.now() / 1000);
  const setMode = (id: string, mode: Mode | null) =>
    setModes((m) => {
      const next = { ...m };
      if (mode) next[id] = mode;
      else delete next[id];
      return next;
    });
  const users = (id: string) =>
    config.rules.filter((r) => r.actions.some((a) => a.type === "app" && a.app === id));

  async function runCheck(id: string) {
    setModes((m) => (m[id] ? m : { ...m, [id]: "guide" }));
    setChecks((c) => ({ ...c, [id]: { ...c[id], running: true } }));
    try {
      const result = await call<AppCheck>("app_check", { app: id }, { async: true, timeoutMs: 90_000 });
      setChecks((c) => ({ ...c, [id]: { running: false, result, time: Math.floor(Date.now() / 1000) } }));
      if (result.resumed) notify({ title: t("apps.check.resumed"), variant: "success" });
    } catch (err) {
      setChecks((c) => ({ ...c, [id]: { running: false, error: tError(err) } }));
    }
  }

  /** Links a Plex connection to the owner's account through plex.tv, then checks it. */
  async function runLink(id: string) {
    const stop = new AbortController();
    const update = (next: LinkState | null) =>
      setLinks((l) => {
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
    update({ running: true, cancel });
    try {
      // The code lives 15 minutes; the router gives up when it expires.
      await call("plex_link", { app: id }, {
        async: true,
        timeoutMs: 31 * 60_000,
        signal: stop.signal,
        onProgress: (pin) => update({ running: true, pin: pin as PlexPin, cancel }),
      });
      update(null);
      notify({ title: t("apps.link.done"), variant: "success" });
      await reload();
      void runCheck(id);
    } catch (err) {
      if (err instanceof RpcError && err.code === "aborted") return;
      update({ running: false, error: tError(err) });
    }
  }

  async function trust(app: App, fingerprint: string) {
    if (!config) return;
    setTrusting(app.id);
    const apps = config.apps.map((a) => (a.$key === app.$key ? ({ ...a, fingerprint } as App) : a));
    const out = await saveConfig({ ...config, apps }, []);
    setTrusting(null);
    if (out && !out.saved) notify({ title: t("save.failed", { n: out.issues.length }), variant: "error" });
    if (out?.saved) void runCheck(app.id);
  }

  return (
    <div className="grid gap-4">
      <SectionCard
        title={t("apps.title")}
        description={t("apps.desc")}
        action={
          <div className="flex flex-wrap items-center gap-2">
            <Select<AppType>
              size="sm"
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
              size="sm"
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
          <Empty size="sm" title={t("apps.empty")} description={t("apps.emptyDesc")} />
        ) : (
          <ul className="grid gap-3">
            {config.apps.map((app, i) => {
              const mode = modes[app.id];
              const live = status?.apps?.find((s) => s.id === app.id);
              const check = checks[app.id];
              const link = links[app.id];
              const used = users(app.id);
              // A link in progress shows its step before the device key is saved.
              const auth = link ? "plex_tv" : appAuth(app, savedSecrets);
              return (
                <li key={app.$key} className="grid gap-3 rounded-lg border border-kumo-line p-3 @md:p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="grid min-w-0 gap-0.5">
                      <span className="flex flex-wrap items-center gap-2">
                        <span data-raw-value="true" className="truncate font-medium text-kumo-strong">
                          {app.name || app.id}
                        </span>
                        <Badge variant="outline" className="border-kumo-line">
                          {translateOr(lang, "apps.type", app.type)}
                        </Badge>
                        {live?.paused && <Badge variant="warning">{t("apps.paused")}</Badge>}
                        {live && !live.paused && live.checked > 0 && (
                          <Badge variant={live.error ? "error" : "success"}>
                            {live.error ? t("apps.syncBad") : t("apps.syncOk")}
                          </Badge>
                        )}
                      </span>
                      <span className="text-xs text-kumo-subtle">
                        <span data-raw-value="true" className="font-mono">{app.id}</span>
                        {" · "}
                        <span data-raw-value="true" className="font-mono">{app.url}</span>
                        {" · "}
                        {app.interval > 0
                          ? t("apps.every", { n: Math.max(1, Math.round(app.interval / 60)) })
                          : t("apps.reconcileOff")}
                        {" · "}
                        {used.length > 0
                          ? t("apps.usedBy", { name: used.map((r) => r.name || r.id).join(", ") })
                          : t("apps.unused")}
                      </span>
                      {live && live.checked > 0 && (
                        <span className="text-xs text-kumo-subtle">
                          {t("apps.lastCheck")} <Ago secs={live.checked} now={now} />
                          {" · "}
                          {live.port !== null ? t("apps.check.port", { port: live.port }) : t("apps.check.noPort")}
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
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
                        onClick={() => setMode(app.id, mode === "edit" ? null : "edit")}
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
                      onDone={() => setMode(app.id, null)}
                      check={check}
                      onCheck={(id) => void runCheck(id)}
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
                        onTrust={(spki) => void trust(app, spki)}
                      />
                      <div className="flex justify-end">
                        <Button size="sm" variant="secondary" onClick={() => setMode(app.id, null)}>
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
                  onCheck={(id) => void runCheck(id)}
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
        description={
          deleteTarget && users(deleteTarget.app.id).length > 0
            ? t("apps.deleteUsed", { n: users(deleteTarget.app.id).length })
            : t("apps.deleteConfirmDesc")
        }
        confirmLabel={t("common.delete")}
        confirmVariant="destructive"
        onConfirm={() => {
          const target = deleteTarget;
          setDeleteTarget(null);
          if (target) void saveConfig({ ...config, apps: config.apps.filter((a) => a.$key !== target.app.$key) }, []);
        }}
      >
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
