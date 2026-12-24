// The Apps tab (PLAN §4.6): connections to qBittorrent, Plex and Download
// Station, with a setup guide, a read-only check, and "create rule" while no
// enabled rule uses them.
import { useState } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp } from "../app/context";
import { Ago, EmptyState } from "../components/Bits";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { IssueList } from "../components/Fields";
import { SectionCard } from "../components/SectionCard";
import { appAuth, appRefs, ruleFromApp } from "../core/config";
import { formatTime } from "../core/format";
import { translateOr } from "../i18n";
import { APP_TYPES, type App, type AppType, type Issue } from "../core/types";
import { AppEditor, intervalText } from "./apps/AppEditor";
import { AppGuide, PermissionNote, permKey } from "./apps/AppGuide";
import { useConnections } from "./apps/useConnections";

type Mode = "guide" | "edit";

export function AppsPage() {
  const { config, savedSecrets, status, lang, overlays, saveConfig, openNewRule, confirmDiscard, t } = useApp();
  const [addType, setAddType] = useState<AppType>("qbittorrent");
  const [newDraft, setNewDraft] = useState<App | null>(null);
  // Open cards by connection ID.
  const [modes, setModes] = useState<Record<string, Mode>>({});
  // A check or a link shows its result in the guide.
  const { draft, usedBy, runCheck, runLink, bind } = useConnections((id) => setModes((m) => (m[id] ? m : { ...m, [id]: "guide" })));
  const [deleteTarget, setDeleteTarget] = useState<{ app: App; anchor: HTMLElement; issues?: Issue[] } | null>(null);
  const [deleting, setDeleting] = useState(false);

  if (!config) return null;
  const now = status?.now ?? Math.floor(Date.now() / 1000);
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
              onClick={() => setNewDraft(draft(addType))}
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
              const state = bind(app.id);
              const { check, link } = state;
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
                        <span data-raw-value="true" className="min-w-0 font-mono break-all">{app.url}</span>
                        <span>{intervalText(app.interval, t)}</span>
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
                      {!usedBy(app.id) && (
                        <Button size="sm" variant="secondary" onClick={() => openNewRule(ruleFromApp(config, app))}>
                          {t("apps.createRule")}
                        </Button>
                      )}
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
                    <Banner
                      variant="error"
                      size="sm"
                      description={
                        <span className="grid gap-0.5">
                          <span data-raw-value="true">{live.error}</span>
                          <span>{t("apps.syncBadDesc")}</span>
                        </span>
                      }
                    />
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
                      {...state}
                      onCheck={(id, d) => void runCheck(id, d)}
                      onLink={(id) => void runLink(id)}
                    />
                  )}
                  {mode === "guide" && (
                    <div className="grid gap-4 border-t border-kumo-line pt-4">
                      <PermissionNote type={app.type} auth={auth} />
                      <AppGuide
                        app={app}
                        auth={auth}
                        {...state}
                        linked={savedSecrets.has(`apps/${app.id}/device_key`)}
                        onLink={() => void runLink(app.id)}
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
                  {...bind(newDraft.id)}
                  onCheck={(id, d) => void runCheck(id, d)}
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
