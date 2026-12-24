// Adapted from bifrost (MIT): web/src/app/context.tsx.
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { KumoLocaleProvider } from "@cloudflare/kumo/utils";
import { Toasty, useKumoToastManager } from "@cloudflare/kumo/components/toast";
import { TooltipProvider } from "@cloudflare/kumo/components/tooltip";
import { localizeKumoLabels } from "../i18n/kumo-labels";
import { getKumoTranslations, t as translate, translateError, type MessageKey } from "../i18n";
import { annotate, freshList, hasInvalidNumber, headerRows, stripMeta } from "../core/config";
import { homeState, isStatus, loadGate, newerSnapshot, type HomeState } from "../core/format";
import { createClient, RpcError, type CallOptions, type Client, type GetOutcome } from "../core/rpc";
import type {
  Config,
  Issue,
  LoadData,
  Restarted,
  Rule,
  RuleStatus,
  SaveReply,
  Status,
  StatusReply,
  UiLang,
  UiMode,
} from "../core/types";

export type TabId = "overview" | "apps" | "channels" | "settings" | "diagnostics";

export const STATUS_FILE_POLL_MS = 5_000;
export const STATUS_CALL_MS = 30_000;
/** After a save, how long and how often the page reads the status file for the restarted sessions. */
const FOLLOW_MS = 60_000;
const FOLLOW_POLL_MS = 2_000;
/** Targets that write config; a load that started before one of them is stale. */
const CONFIG_WRITES = new Set(["save", "plex_link", "import_lucky"]);
/** Targets that change something or run a step: a timeout leaves the outcome open. */
const ACTIONS = new Set([
  ...CONFIG_WRITES, "enable", "disable", "probe", "resync", "fw_apply", "test_step", "test_channel", "app_check",
  "ssh_keygen", "ssh_import", "ssh_trust", "ui",
]);

/**
 * What a save did. Not saved: `issues` from validation, or `reason`
 * `conflict` (another writer changed the config: reload, the draft stays) or
 * `stale` (the page could not read back an earlier save: reload first).
 * `superseded` (another save from this page finished first: the draft stays
 * and can be saved again on the new config).
 * Saved: `loaded` is false when the read-back failed, so the page's config is
 * stale; `data` is what the read-back returned and `version` the version the
 * save wrote. Null: the call failed (a toast said why).
 */
export type SaveOutcome =
  | { saved: true; loaded: boolean; data: LoadData | null; version: string; reloaded: boolean | string; restarted: Restarted[] }
  | { saved: false; issues: Issue[]; reason?: "conflict" | "stale" | "invalid" | "superseded" }
  | null;

type Vars = Record<string, string | number>;

export interface AppContextValue {
  lang: UiLang;
  mode: UiMode;
  overlays: HTMLElement;
  tab: TabId;
  setTab: (tab: TabId) => void;
  /** Rule the home page should open in the editor: a saved one by ID or a new draft (an app's Create rule). */
  editRequest: { id: string; draft?: Rule; seq: number } | null;
  openRuleEditor: (id: string) => void;
  openNewRule: (draft: Rule) => void;
  /** Rule whose details the home page should open, with the focus on its run record. */
  runRequest: { id: string; seq: number } | null;
  openRunRecord: (id: string) => void;
  data: LoadData | null;
  /** The loaded config with page metadata (`$key`, `$orig`). */
  config: Config | null;
  savedSecrets: ReadonlySet<string>;
  /** A save succeeded but reading it back failed: full saves wait for a reload. */
  configStale: boolean;
  /** The last save met a newer config on the router. */
  configConflict: boolean;
  enabled: boolean | null;
  running: boolean | null;
  status: Status | null;
  /** When the daemon last answered (ms); 0 before the first answer. */
  statusTime: number;
  /** The last `status` call failed: the status shown may be old. */
  statusLost: boolean;
  /**
   * The daemon confirmed the status shown: it runs, the last `status` call
   * answered and named the same start. Otherwise `status` holds no `current`
   * mappings and actions that write stay off.
   */
  statusLive: boolean;
  loadError: string | null;
  loginExpired: boolean;
  savingUi: boolean;
  uiError: string | null;
  changeLang: (next: UiLang) => void;
  changeMode: (next: UiMode) => void;
  call: <T>(target: string, input?: unknown, options?: CallOptions) => Promise<T>;
  reload: () => Promise<LoadData | null>;
  refreshStatus: () => Promise<void>;
  setEnabled: (enabled: boolean, running: boolean) => void;
  /** Saves `next`, built from `base` (the `config` it was edited from). */
  saveConfig: (next: Config, clear: string[], base: Config) => Promise<SaveOutcome>;
  /** Waits until the restarted session `s` holds a mapping; null at the deadline or on abort. */
  waitMapped: (s: Restarted, signal?: AbortSignal) => Promise<RuleStatus | null>;
  /** Marks the editor `id` as holding unsaved changes (or not). */
  setDirty: (id: string, dirty: boolean) => void;
  /** True when there is nothing unsaved in `ids` (all editors when omitted), or the user agrees to drop it. */
  confirmDiscard: (ids?: string[]) => boolean;
  /**
   * A `test_step` or `test_channel` reply that ran nothing because the
   * config is not the version the page confirmed: says so and reloads, so
   * only a new confirmation can run it. False for any other reply.
   */
  refusedTest: (reply: unknown) => Promise<boolean>;
  t: (key: MessageKey, vars?: Vars) => string;
  tError: (err: unknown) => string;
  notify: (opts: { title: string; description?: ReactNode; variant?: "success" | "error" | "warning" | "info" | "default" }) => void;
}

const AppContext = createContext<AppContextValue | null>(null);

function systemDark(): boolean {
  return typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

const sleep = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal?.addEventListener("abort", done, { once: true });
  });

function Inner({ themeRoot, overlays, client, children }: {
  themeRoot: HTMLElement;
  overlays: HTMLElement;
  client: Client;
  children: ReactNode;
}) {
  const toast = useKumoToastManager();
  const toastRef = useRef(toast);
  toastRef.current = toast;

  const [lang, setLang] = useState<UiLang>("zh-CN");
  const [mode, setMode] = useState<UiMode>("system");
  const [dark, setDark] = useState(systemDark);
  const [tab, setTab] = useState<TabId>("overview");
  const [editRequest, setEditRequest] = useState<{ id: string; draft?: Rule; seq: number } | null>(null);
  const [runRequest, setRunRequest] = useState<{ id: string; seq: number } | null>(null);
  const [data, setData] = useState<LoadData | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [configStale, setConfigStale] = useState(false);
  const [configConflict, setConfigConflict] = useState(false);
  const [enabled, setEnabledState] = useState<boolean | null>(null);
  const [running, setRunning] = useState<boolean | null>(null);
  const [status, setStatusState] = useState<Status | null>(null);
  const [statusTime, setStatusTime] = useState(0);
  const [statusLost, setStatusLost] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loginExpired, setLoginExpired] = useState(false);
  const [settled, setSettled] = useState(false);
  const [savingUi, setSavingUi] = useState(false);
  const [uiError, setUiError] = useState<string | null>(null);

  const langRef = useRef(lang);
  langRef.current = lang;
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const runningRef = useRef(running);
  runningRef.current = running;
  const statusRef = useRef(status);
  const configRef = useRef(config);
  configRef.current = config;
  const dataRef = useRef(data);
  dataRef.current = data;
  const staleRef = useRef(configStale);
  staleRef.current = configStale;
  /** The `config_version` of the config shown. */
  const versionRef = useRef<string | undefined>(undefined);
  /** The version each loaded config came with: a save sends its base's version. */
  const versionOf = useRef(new WeakMap<Config, string>()).current;
  /** The `boot_id` the last `status` call named; null before it or while it is unknown. */
  const bootRef = useRef<string | null>(null);
  const [boot, setBoot] = useState<string | null>(null);
  const confirmBoot = useCallback((id: string | null) => {
    bootRef.current = id;
    setBoot(id);
  }, []);

  const t = useCallback((key: MessageKey, vars?: Vars) => translate(lang, key, vars), [lang]);

  const tError = useCallback((err: unknown) => {
    if (err instanceof RpcError) {
      // Backend messages are Chinese and shown as they are.
      if (err.code === "backend") return err.message;
      return translateError(langRef.current, err.code, err.message);
    }
    if (err instanceof Error && err.message) return err.message;
    return translateError(langRef.current, "internal");
  }, []);

  const notify = useCallback<AppContextValue["notify"]>((opts) => {
    toastRef.current.add({ title: opts.title, description: opts.description, variant: opts.variant ?? "default" });
  }, []);

  // Loads may overlap (a save, a link and an import each reload). Only the
  // newest load is applied or reports its failure; a later load or config
  // write makes an earlier one stale.
  const gate = useState(loadGate)[0];

  const call = useCallback(async <T,>(target: string, input?: unknown, options?: CallOptions) => {
    try {
      return await client.call<T>(target, input, { lang: langRef.current, ...options });
    } catch (err) {
      if (err instanceof RpcError && err.code === "login_expired") setLoginExpired(true);
      // The request may have reached the router: the page cannot tell whether it ran.
      if (err instanceof RpcError && err.code === "timeout" && ACTIONS.has(target)) throw new RpcError("outcome_unknown");
      throw err;
    } finally {
      // Even a failed write may have written.
      if (CONFIG_WRITES.has(target)) gate.write();
    }
  }, [client, gate]);

  const reload = useCallback(async () => {
    const n = gate.begin();
    try {
      const next = await call<LoadData>("load");
      if (!gate.current(n)) return null;
      const annotated = annotate(next.config);
      versionOf.set(annotated, next.config_version);
      versionRef.current = next.config_version;
      configRef.current = annotated;
      dataRef.current = next;
      setData(next);
      setConfig(annotated);
      setEnabledState(next.enabled);
      staleRef.current = false;
      setConfigStale(false);
      setConfigConflict(false);
      setLoadError(null);
      return next;
    } catch (err) {
      if (!gate.current(n)) return null;
      setLoadError(tError(err));
      // A copy is shown but may be outdated: saving waits for a fresh one.
      if (configRef.current) {
        staleRef.current = true;
        setConfigStale(true);
      }
      return null;
    }
  }, [call, tError, gate, versionOf]);

  // Every status, from the file or the `status` call, goes through here:
  // a snapshot of another daemon start, or older than the one shown, is
  // dropped. True when it was taken.
  const acceptStatus = useCallback((next: Status) => {
    if (!newerSnapshot(statusRef.current, next, bootRef.current)) return false;
    statusRef.current = next;
    setStatusState(next);
    setStatusTime(Date.now());
    return true;
  }, []);

  const clearStatus = useCallback(() => {
    statusRef.current = null;
    setStatusState(null);
  }, []);

  const statusSeq = useRef(0);
  const refreshStatus = useCallback(async () => {
    const seq = ++statusSeq.current;
    try {
      const reply = await call<StatusReply>("status");
      if (seq !== statusSeq.current) return;
      setStatusLost(false);
      setRunning(reply.running);
      runningRef.current = reply.running;
      if (reply.running && isStatus(reply.status)) {
        // The control socket answered: this start is the one to show.
        confirmBoot(reply.status.boot_id ?? "");
        acceptStatus(reply.status);
        setStatusTime(Date.now());
      } else if (!reply.running) {
        confirmBoot(null);
        clearStatus();
        setStatusTime(Date.now());
      }
    } catch (err) {
      // The next poll tries again; a lost session shows its own banner.
      if (seq === statusSeq.current && !(err instanceof RpcError && err.code === "login_expired")) setStatusLost(true);
    }
  }, [call, acceptStatus, clearStatus, confirmBoot]);

  // Boot: load (config + UI preferences), then the first status.
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const loaded = await reload();
      if (cancelled) return;
      if (loaded) {
        if (loaded.ui.lang) setLang(loaded.ui.lang);
        if (loaded.ui.mode) setMode(loaded.ui.mode);
        setRunning(loaded.running);
      }
      setSettled(true);
      await refreshStatus();
    })();
    return () => {
      cancelled = true;
    };
  }, [reload, refreshStatus]);

  // Live updates: the status file every 5 s and the `status` target every 30 s,
  // both only while the page is visible. Hiding the page aborts a read in flight.
  useEffect(() => {
    if (!settled) return;
    let fileTimer: ReturnType<typeof setTimeout> | null = null;
    let callTimer: ReturnType<typeof setTimeout> | null = null;
    let gen = 0;
    let inflight: AbortController | null = null;
    const visible = () => document.visibilityState === "visible";

    const readFile = async (g: number) => {
      if (g !== gen || !visible()) return;
      if (runningRef.current) {
        inflight = new AbortController();
        let got: GetOutcome | null = null;
        try {
          got = await client.readStatusFile(inflight.signal);
        } catch {
          got = null;
        }
        if (g !== gen) return;
        if (got?.kind === "json" && runningRef.current && isStatus(got.value)) {
          // A snapshot of an unconfirmed start: ask the daemon which one runs.
          if (!acceptStatus(got.value) && (got.value.boot_id ?? "") !== bootRef.current) await refreshStatus();
        } else if (got?.kind === "missing" && runningRef.current) {
          // A clean exit removes the file: confirm with the daemon.
          await refreshStatus();
        }
      }
      if (g === gen) fileTimer = setTimeout(() => void readFile(g), STATUS_FILE_POLL_MS);
    };
    const callStatus = async (g: number) => {
      if (g !== gen || !visible()) return;
      await refreshStatus();
      if (g === gen) callTimer = setTimeout(() => void callStatus(g), STATUS_CALL_MS);
    };
    const start = (initial: boolean) => {
      const g = ++gen;
      if (!initial) void refreshStatus();
      fileTimer = setTimeout(() => void readFile(g), STATUS_FILE_POLL_MS);
      callTimer = setTimeout(() => void callStatus(g), STATUS_CALL_MS);
    };
    const stop = () => {
      gen++;
      inflight?.abort();
      if (fileTimer) clearTimeout(fileTimer);
      if (callTimer) clearTimeout(callTimer);
    };
    const onVisibility = () => {
      stop();
      if (visible()) start(false);
    };
    start(true);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [settled, client, refreshStatus, acceptStatus]);

  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const update = () => setDark(mq.matches);
    mq.addEventListener("change", update);
    return () => mq.removeEventListener("change", update);
  }, []);

  const resolved = mode === "system" ? (dark ? "dark" : "light") : mode;
  useLayoutEffect(() => {
    themeRoot.dataset.mode = resolved;
    themeRoot.style.colorScheme = resolved;
  }, [themeRoot, resolved]);

  useLayoutEffect(() => {
    // Screen readers and hyphenation follow the page language, overlays included.
    themeRoot.lang = lang;
    overlays.lang = lang;
    return localizeKumoLabels(themeRoot, lang);
  }, [themeRoot, overlays, lang]);

  const saveUi = useCallback(async (nextLang: UiLang, nextMode: UiMode) => {
    const prevLang = langRef.current;
    const prevMode = modeRef.current;
    if (nextLang === prevLang && nextMode === prevMode) return;
    setUiError(null);
    setSavingUi(true);
    setLang(nextLang);
    setMode(nextMode);
    try {
      await call("ui", { lang: nextLang, mode: nextMode });
    } catch (err) {
      setLang(prevLang);
      setMode(prevMode);
      setUiError(tError(err));
    } finally {
      setSavingUi(false);
    }
  }, [call, tError]);

  const changeLang = useCallback((next: UiLang) => void saveUi(next, modeRef.current), [saveUi]);
  const changeMode = useCallback((next: UiMode) => void saveUi(langRef.current, next), [saveUi]);

  const setEnabled = useCallback((nextEnabled: boolean, nextRunning: boolean) => {
    setEnabledState(nextEnabled);
    setRunning(nextRunning);
    runningRef.current = nextRunning;
    // Replies to status requests sent before the switch describe the old state.
    statusSeq.current++;
    confirmBoot(null);
    if (!nextRunning) clearStatus();
  }, [clearStatus, confirmBoot]);

  const waitMapped = useCallback(async (s: Restarted, signal?: AbortSignal) => {
    const deadline = Date.now() + FOLLOW_MS;
    const mine = (st: Status | null) => st?.rules.find((r) => r.id === s.id && (r.session ?? 0) >= s.session) ?? null;
    let seen = mine(statusRef.current);
    while (!signal?.aborted && Date.now() < deadline && seen?.phase !== "mapped") {
      await sleep(FOLLOW_POLL_MS, signal);
      if (signal?.aborted) break;
      try {
        const got = await client.readStatusFile(signal, Math.max(1000, deadline - Date.now()));
        // Only a snapshot of the confirmed start, newer than the one shown, counts.
        if (got.kind === "json" && isStatus(got.value) && acceptStatus(got.value)) seen = mine(got.value) ?? seen;
      } catch {
        // Aborted or timed out: the loop condition decides.
      }
    }
    return seen?.phase === "mapped" ? seen : null;
  }, [client, acceptStatus]);

  // Waits for the first mapping of each restarted session, then reports
  // whether its public address changed and what the daemon decided.
  const followAbort = useRef<AbortController | null>(null);
  const follow = useCallback(async (started: Restarted[], rules: Rule[]) => {
    followAbort.current?.abort();
    const stop = new AbortController();
    followAbort.current = stop;
    const results = await Promise.all(started.map((s) => waitMapped(s, stop.signal)));
    if (stop.signal.aborted) return;
    const tr = (key: MessageKey, vars: Vars) => translate(langRef.current, key, vars);
    let variant: "success" | "info" | "warning" = "success";
    const lines = started.map((s, i) => {
      const name = rules.find((r) => r.id === s.id)?.name || s.id;
      const r = results[i];
      const addr = r?.current ?? r?.mapped ?? null;
      if (r && addr) {
        const trigger = r.trigger ?? "";
        const ran = (s.seq !== undefined && (r.last_seq ?? 0) > s.seq) || trigger.startsWith("queued:");
        if (addr === s.saved) {
          if (trigger === "same" && !ran) return tr("restart.same", { name, addr });
          if (variant === "success") variant = "info";
          return ran ? tr("restart.sameRuns", { name, addr }) : tr("restart.sameUnknown", { name, addr });
        }
        if (variant === "success") variant = "info";
        return s.saved ? tr("restart.changed", { name, old: s.saved, addr }) : tr("restart.first", { name, addr });
      }
      variant = "warning";
      const now = statusRef.current?.rules.find((x) => x.id === s.id);
      return now?.phase === "failing" ? tr("restart.failing", { name, error: now.error }) : tr("restart.pending", { name });
    });
    toastRef.current.add({
      title: tr("restart.title", {}),
      description: (
        <ul className="grid gap-1">
          {lines.map((line, i) => <li key={i}>{line}</li>)}
        </ul>
      ),
      variant,
      // A changed or missing mapping stays until closed: something may need a manual update.
      timeout: variant === "success" ? undefined : 0,
    });
  }, [waitMapped]);

  useEffect(() => () => followAbort.current?.abort(), []);

  // Saves run one at a time. Each keeps the version of the config it was
  // built from: when an earlier save changed the config meanwhile, it is
  // refused rather than sent with a newer version, which would undo that save.
  const saveChain = useRef<Promise<unknown>>(Promise.resolve());
  const saveConfig = useCallback((next: Config, clear: string[], base: Config): Promise<SaveOutcome> => {
    const baseVersion = versionOf.get(base);
    const run = async (): Promise<SaveOutcome> => {
      if (staleRef.current || baseVersion === undefined) return { saved: false, issues: [], reason: "stale" };
      if (baseVersion !== versionRef.current) {
        notify({
          title: translate(langRef.current, "save.superseded"),
          description: translate(langRef.current, "save.supersededDesc"),
          variant: "warning",
        });
        return { saved: false, issues: [], reason: "superseded" };
      }
      if (hasInvalidNumber(next)) {
        notify({ title: translate(langRef.current, "save.invalidNumber"), variant: "error" });
        return { saved: false, issues: [], reason: "invalid" };
      }
      followAbort.current?.abort();
      const tr = (key: MessageKey) => translate(langRef.current, key);
      // Secret header rows: kept (loaded, still blank) or new (inherit nothing).
      const rows = headerRows(next, new Set(dataRef.current?.secrets), clear);
      try {
        const reply = await call<SaveReply>("save", {
          config: stripMeta(next),
          clear,
          fresh: [...freshList(base, next), ...rows.fresh],
          keep: rows.keep,
          renamed: rows.renamed,
          base_version: baseVersion,
        });
        if (!reply.saved) {
          if (reply.conflict || reply.code === "config_conflict" || reply.code === "version_required") {
            setConfigConflict(true);
            return { saved: false, issues: [], reason: "conflict" };
          }
          return { saved: false, issues: reply.issues ?? [] };
        }
        const version = reply.config_version ?? "";
        versionRef.current = version;
        const restarted = reply.restarted ?? [];
        if (reply.reloaded === true) {
          notify({ title: tr("save.done"), variant: "success" });
          if (restarted.length) void follow(restarted, next.rules);
        } else if (reply.reloaded === false) {
          notify({ title: tr("save.doneNotRunning"), variant: "success" });
        } else {
          notify({
            title: tr("save.reloadFailed"),
            description: reply.reload_code ? translateError(langRef.current, reply.reload_code) : String(reply.reloaded ?? ""),
            variant: "warning",
          });
        }
        // Null: it failed (the page is now stale) or a newer load replaced it.
        const loaded = await reload();
        void refreshStatus();
        return { saved: true, loaded: loaded !== null, data: loaded, version, reloaded: reply.reloaded ?? false, restarted };
      } catch (err) {
        notify({ title: tError(err), variant: "error" });
        return null;
      }
    };
    const result = saveChain.current.then(run, run);
    saveChain.current = result;
    return result;
  }, [call, notify, follow, reload, refreshStatus, tError, versionOf]);

  // Unsaved editors, by ID. Replacing or leaving one asks first.
  const dirty = useRef(new Set<string>());
  const setDirty = useCallback((id: string, isDirty: boolean) => {
    if (isDirty) dirty.current.add(id);
    else dirty.current.delete(id);
  }, []);
  const confirmDiscard = useCallback((ids?: string[]) => {
    const pending = ids ? ids.filter((id) => dirty.current.has(id)) : [...dirty.current];
    if (pending.length === 0) return true;
    const ok = window.confirm(translate(langRef.current, "dirty.confirm"));
    if (ok) for (const id of pending) dirty.current.delete(id);
    return ok;
  }, []);
  useEffect(() => {
    const onUnload = (e: BeforeUnloadEvent) => {
      if (dirty.current.size === 0) return;
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => window.removeEventListener("beforeunload", onUnload);
  }, []);

  const openRuleEditor = useCallback((id: string) => {
    setEditRequest((prev) => ({ id, seq: (prev?.seq ?? 0) + 1 }));
    setTab("overview");
  }, []);

  const openNewRule = useCallback((draft: Rule) => {
    setEditRequest((prev) => ({ id: draft.id, draft, seq: (prev?.seq ?? 0) + 1 }));
    setTab("overview");
  }, []);

  const openRunRecord = useCallback((id: string) => {
    setRunRequest((prev) => ({ id, seq: (prev?.seq ?? 0) + 1 }));
    setTab("overview");
  }, []);

  const refusedTest = useCallback(async (reply: unknown) => {
    if ((reply as { conflict?: boolean } | null)?.conflict !== true) return false;
    notify({ title: translate(langRef.current, "test.conflict"), description: translate(langRef.current, "test.conflictDesc"), variant: "warning" });
    await reload();
    return true;
  }, [notify, reload]);

  const savedSecrets = useMemo(() => new Set(data?.secrets ?? []), [data]);

  // Without a confirmed start the mappings may be gone: show the last ones only.
  const statusLive = running === true && !statusLost && status !== null && boot !== null && (status.boot_id ?? "") === boot;
  const shownStatus = useMemo(
    () => (status && !statusLive ? { ...status, rules: status.rules.map((r) => ({ ...r, current: null })) } : status),
    [status, statusLive],
  );

  const value = useMemo<AppContextValue>(() => ({
    lang, mode, overlays, tab, setTab, editRequest, openRuleEditor, openNewRule, runRequest, openRunRecord,
    data, config, savedSecrets, configStale, configConflict, enabled, running, status: shownStatus, statusTime,
    statusLost, statusLive, loadError, loginExpired, savingUi, uiError, changeLang, changeMode, call, reload, refreshStatus, setEnabled,
    saveConfig, waitMapped, setDirty, confirmDiscard, refusedTest, t, tError, notify,
  }), [
    lang, mode, overlays, tab, editRequest, openRuleEditor, openNewRule, runRequest, openRunRecord, data, config,
    savedSecrets, configStale, configConflict, enabled, running, shownStatus, statusTime, statusLost, statusLive, loadError,
    loginExpired, savingUi, uiError, changeLang, changeMode, call, reload, refreshStatus, setEnabled, saveConfig,
    waitMapped, setDirty, confirmDiscard, refusedTest, t, tError, notify,
  ]);

  // Do not paint until the first load settles, so the language does not flip.
  if (!settled) return null;

  return (
    <KumoLocaleProvider translations={getKumoTranslations(lang)}>
      <TooltipProvider>
        <AppContext.Provider value={value}>{children}</AppContext.Provider>
      </TooltipProvider>
    </KumoLocaleProvider>
  );
}

export function AppProvider({ themeRoot, overlays, children }: {
  themeRoot: HTMLElement;
  overlays: HTMLElement;
  children: ReactNode;
}) {
  const client = useMemo(() => createClient(), []);
  return (
    <Toasty container={overlays}>
      <Inner themeRoot={themeRoot} overlays={overlays} client={client}>
        {children}
      </Inner>
    </Toasty>
  );
}

export function useApp(): AppContextValue {
  const ctx = useContext(AppContext);
  if (!ctx) throw new Error("useApp must be used inside AppProvider");
  return ctx;
}

/** The conclusion the header and the home page share. */
export function useHomeState(): HomeState {
  const { config, enabled, running, status, statusLive, statusLost } = useApp();
  return homeState({ enabled, running, live: statusLive, lost: statusLost }, status, config?.rules ?? []);
}
