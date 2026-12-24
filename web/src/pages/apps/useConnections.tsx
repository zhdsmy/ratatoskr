// What happens to an app connection besides editing it: check it
// (`app_check`), link it to a Plex account (`plex_link`), trust its key. The
// Apps page and the add wizard share this (ui-rpc.md §3).
import { useRef, useState } from "react";
import { useApp } from "../../app/context";
import { appAuth, appRefs, newApp, stripMeta } from "../../core/config";
import { RpcError } from "../../core/rpc";
import type { App, AppCheck, AppType, LoadData, PlexLinkReply, PlexPin } from "../../core/types";
import { ReloadedNote } from "../rules/LuckyImport";
import type { CheckState, LinkState } from "./AppGuide";

/** `onStart` hears which connection a check or a link begins for. */
export function useConnections(onStart?: (id: string) => void) {
  const { config, data, call, reload, saveConfig, notify, t, tError } = useApp();
  const [checks, setChecks] = useState<Record<string, CheckState>>({});
  const [links, setLinks] = useState<Record<string, LinkState>>({});
  const [trusting, setTrusting] = useState<string | null>(null);
  const seq = useRef(0);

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

  async function runCheck(id: string, d: LoadData | null = data) {
    const mine = ++seq.current;
    const snapshot = snapshotOf(id, d);
    onStart?.(id);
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
    onStart?.(id);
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

  /** An unsaved connection to an app of `type`, called like the app. */
  const draft = (type: AppType): App => {
    const apps = config?.apps ?? [];
    const n = apps.filter((a) => a.type === type).length;
    const app = newApp(type, apps.map((a) => a.id), data?.defaults.app_interval[type] ?? 600);
    return { ...app, name: `${t(`apps.type.${type}`)}${n > 0 ? ` ${n + 1}` : ""}` };
  };

  /** The enabled rule that uses connection `id`: a connection serves one (`app_in_use`). */
  const usedBy = (id: string) => config && appRefs(config, id).find((r) => r.state !== "disabled")?.ruleName;

  /** What the guide and the editor show and do for connection `id`. */
  const bind = (id: string) => ({
    check: checkOf(id),
    link: links[id],
    trusting: trusting === id,
    onTrust: (spki: string) => void trust(id, spki),
  });

  return { draft, usedBy, runCheck, runLink, bind };
}
