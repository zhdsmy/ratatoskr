// Adapted from bifrost (MIT): web/src/app/App.tsx.
import { useState } from "react";
// The full-bleed page icon. /res/icon-ratatoskr.png is the software center
// list icon, which is smaller and rounder (see scripts/build-icon.mjs).
import iconUrl from "../../icon-ratatoskr.svg";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Select } from "@cloudflare/kumo/components/select";
import { Tabs } from "@cloudflare/kumo/components/tabs";
import { AppProvider, useApp, type TabId } from "./context";
import { HEADER_VARIANT, formatTime, headerState } from "../core/format";
import type { UiLang, UiMode } from "../core/types";
import { OverviewPage } from "../pages/OverviewPage";
import { RulesPage } from "../pages/RulesPage";
import { AppsPage } from "../pages/AppsPage";
import { ChannelsPage } from "../pages/ChannelsPage";
import { SettingsPage } from "../pages/SettingsPage";
import { DiagnosticsPage } from "../pages/DiagnosticsPage";

declare global {
  interface Window {
    reload_Soft_Center?: () => void;
  }
}

const PAGES: Record<TabId, () => React.JSX.Element | null> = {
  overview: OverviewPage,
  rules: RulesPage,
  apps: AppsPage,
  channels: ChannelsPage,
  settings: SettingsPage,
  diagnostics: DiagnosticsPage,
};

function AppShell() {
  const {
    lang, mode, overlays, tab, setTab, data, enabled, running, status, loadError, loginExpired,
    savingUi, uiError, changeLang, changeMode, configStale, configConflict, statusLost, statusTime,
    reload, refreshStatus, confirmDiscard, t,
  } = useApp();
  const [reloading, setReloading] = useState(false);
  // Bumped by a reload: the pages mount again, so no editor keeps a draft of the old config.
  const [epoch, setEpoch] = useState(0);
  /** Loads the saved config again; unsaved edits are dropped, so it asks first. */
  const reloadConfig = async () => {
    if (!confirmDiscard()) return;
    setReloading(true);
    const loaded = await reload();
    setReloading(false);
    if (loaded) setEpoch((n) => n + 1);
  };
  // Pages stay mounted once opened, so an unsaved editor survives a tab switch.
  const [visited, setVisited] = useState<Set<TabId>>(() => new Set([tab]));
  if (!visited.has(tab)) setVisited(new Set([...visited, tab]));

  const state = headerState(enabled, running, status);
  const langItems: Record<UiLang, string> = { "zh-CN": t("header.language.zhCN"), en: t("header.language.en") };
  const modeItems: Record<UiMode, string> = {
    dark: t("header.mode.dark"),
    light: t("header.mode.light"),
    system: t("header.mode.system"),
  };
  const tabItems: Array<{ value: TabId; label: string }> = [
    { value: "overview", label: t("tab.overview") },
    { value: "rules", label: t("tab.rules") },
    { value: "apps", label: t("tab.apps") },
    { value: "channels", label: t("tab.channels") },
    { value: "settings", label: t("tab.settings") },
    { value: "diagnostics", label: t("tab.diagnostics") },
  ];
  const uiDisabled = !data || savingUi;

  return (
    <main className="@container rounded-xl border border-kumo-line bg-kumo-base text-kumo-default">
      <header className="flex flex-wrap items-center justify-between gap-3 border-b border-kumo-line px-6 py-5">
        <div className="flex min-w-0 items-start gap-3">
          <img src={iconUrl} width={44} height={44} alt="" className="shrink-0" />
          <div className="grid min-w-0 gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <h1 className="text-xl font-semibold text-kumo-strong">{t("app.name")}</h1>
              <Badge appearance="dot" variant={HEADER_VARIANT[state]}>
                {t(`state.${state}`)}
              </Badge>
              {data?.version && (
                <Badge variant="outline" className="border-kumo-line">
                  {data.version}
                </Badge>
              )}
            </div>
            <p className="text-sm text-kumo-subtle">{t("app.subtitle")}</p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Select<UiLang>
            id="ratatoskr-ui-lang"
            aria-label={t("header.language")}
            items={langItems}
            value={lang}
            modal={false}
            container={overlays}
            disabled={uiDisabled}
            onValueChange={(next) => {
              if (next) changeLang(next);
            }}
          />
          <Select<UiMode>
            id="ratatoskr-ui-mode"
            aria-label={t("header.mode")}
            items={modeItems}
            value={mode}
            modal={false}
            container={overlays}
            disabled={uiDisabled}
            onValueChange={(next) => {
              if (next) changeMode(next);
            }}
          />
          <Button
            variant="secondary"
            onClick={() => {
              if (confirmDiscard()) window.reload_Soft_Center?.();
            }}
          >
            {t("header.back")}
          </Button>
        </div>
      </header>

      {(loginExpired || loadError || uiError || configStale || configConflict || (statusLost && running)) && (
        <div className="grid gap-2 border-b border-kumo-line px-6 py-3">
          {loginExpired && (
            <Banner variant="error" role="alert" size="sm" title={t("err.login_expired")} />
          )}
          {loadError && !loginExpired && <Banner variant="error" role="alert" size="sm" title={loadError} />}
          {uiError && <Banner variant="error" role="alert" size="sm" title={uiError} />}
          {/* Saving waits for a fresh copy: a save on an old one would undo other changes. */}
          {(configStale || configConflict) && !loginExpired && (
            <Banner
              variant="alert"
              size="sm"
              title={t(configConflict ? "config.conflict" : "config.stale")}
              description={t(configConflict ? "config.conflictDesc" : "config.staleDesc")}
              action={
                <Button size="sm" variant="secondary" loading={reloading} disabled={reloading} onClick={() => void reloadConfig()}>
                  {t("save.reloadConfig")}
                </Button>
              }
            />
          )}
          {statusLost && running && !loginExpired && (
            <Banner
              variant="alert"
              size="sm"
              title={t("status.lost")}
              description={statusTime > 0 ? t("status.lostAt", { time: formatTime(Math.floor(statusTime / 1000)) }) : t("status.lostNever")}
              action={
                <Button size="sm" variant="secondary" onClick={() => void refreshStatus()}>
                  {t("common.retry")}
                </Button>
              }
            />
          )}
        </div>
      )}

      <div className="border-b border-kumo-line px-6 pt-2">
        <Tabs
          variant="underline"
          size={lang === "en" ? "sm" : "base"}
          tabs={tabItems}
          value={tab}
          onValueChange={(v) => setTab(v as TabId)}
          labels={{ scrollStart: t("tabs.scrollLeft"), scrollEnd: t("tabs.scrollRight") }}
        />
      </div>

      <div className="p-6">
        {data ? (
          (Object.keys(PAGES) as TabId[]).map((id) => {
            if (!visited.has(id)) return null;
            const Page = PAGES[id];
            return (
              <div key={`${id}:${epoch}`} hidden={id !== tab}>
                <Page />
              </div>
            );
          })
        ) : (
          <p className="text-sm text-kumo-subtle">{t("common.loadFailed")}</p>
        )}
      </div>
    </main>
  );
}

export function App({ themeRoot, overlays }: { themeRoot: HTMLElement; overlays: HTMLElement }) {
  return (
    <AppProvider themeRoot={themeRoot} overlays={overlays}>
      <AppShell />
    </AppProvider>
  );
}
