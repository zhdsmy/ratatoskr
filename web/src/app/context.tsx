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
import { annotate, stripMeta } from "../core/config";
import { createClient, RpcError, type CallOptions, type Client } from "../core/rpc";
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

export type TabId = "overview" | "rules" | "apps" | "channels" | "settings" | "diagnostics";

export const STATUS_FILE_POLL_MS = 5_000;
export const STATUS_CALL_MS = 30_000;
/** After a save, how long and how often the page reads the status file for the restarted sessions. */
const FOLLOW_MS = 60_000;
const FOLLOW_POLL_MS = 2_000;

export type SaveOutcome = { saved: true } | { saved: false; issues: Issue[] } | null;

type Vars = Record<string, string | number>;

export interface AppContextValue {
  lang: UiLang;
  mode: UiMode;
  overlays: HTMLElement;
  tab: TabId;
  setTab: (tab: TabId) => void;
  /** Rule the Rules tab should open: a saved one by ID (overview Edit) or a new draft (an app's Create rule). */
  editRequest: { id: string; draft?: Rule; seq: number } | null;
  openRuleEditor: (id: string) => void;
  openNewRule: (draft: Rule) => void;
  data: LoadData | null;
  /** The loaded config with page metadata (`$key`, `$orig`). */
  config: Config | null;
  savedSecrets: ReadonlySet<string>;
  enabled: boolean | null;
  running: boolean | null;
  status: Status | null;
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
  saveConfig: (next: Config, clear: string[]) => Promise<SaveOutcome>;
  t: (key: MessageKey, vars?: Vars) => string;
  tError: (err: unknown) => string;
  notify: (opts: { title: string; description?: string; variant?: "success" | "error" | "warning" | "info" | "default" }) => void;
}

const AppContext = createContext<AppContextValue | null>(null);

function systemDark(): boolean {
  return typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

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
  const [data, setData] = useState<LoadData | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [enabled, setEnabledState] = useState<boolean | null>(null);
  const [running, setRunning] = useState<boolean | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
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

  const call = useCallback(async <T,>(target: string, input?: unknown, options?: CallOptions) => {
    try {
      return await client.call<T>(target, input, { lang: langRef.current, ...options });
    } catch (err) {
      if (err instanceof RpcError && err.code === "login_expired") setLoginExpired(true);
      throw err;
    }
  }, [client]);

  const applyLoad = useCallback((next: LoadData) => {
    setData(next);
    setConfig(annotate(next.config));
    setEnabledState(next.enabled);
  }, []);

  const reload = useCallback(async () => {
    try {
      const next = await call<LoadData>("load");
      applyLoad(next);
      setLoadError(null);
      return next;
    } catch (err) {
      setLoadError(tError(err));
      return null;
    }
  }, [call, applyLoad, tError]);

  const statusSeq = useRef(0);
  const refreshStatus = useCallback(async () => {
    const seq = ++statusSeq.current;
    try {
      const reply = await call<StatusReply>("status");
      if (seq !== statusSeq.current) return;
      setRunning(reply.running);
      setStatus(reply.running ? reply.status : null);
    } catch {
      // The next poll tries again; a lost session shows its own banner.
    }
  }, [call]);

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
  // both only while the page is visible.
  useEffect(() => {
    if (!settled) return;
    let fileTimer: ReturnType<typeof setTimeout> | null = null;
    let callTimer: ReturnType<typeof setTimeout> | null = null;
    let gen = 0;
    const visible = () => document.visibilityState === "visible";

    const readFile = async (g: number) => {
      if (g !== gen || !visible()) return;
      if (runningRef.current) {
        const got = await client.readStatusFile();
        if (g !== gen) return;
        if (got.kind === "json" && got.value && typeof got.value === "object" && runningRef.current) {
          setStatus(got.value as Status);
        } else if (got.kind === "missing" && runningRef.current) {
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
  }, [settled, client, refreshStatus]);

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

  useLayoutEffect(() => localizeKumoLabels(themeRoot, lang), [themeRoot, lang]);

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
    if (!nextRunning) setStatus(null);
  }, []);

  // Waits for the first mapping of each restarted session, then reports
  // whether its public address changed.
  const follow = useCallback(async (started: Restarted[], rules: Rule[]) => {
    const deadline = Date.now() + FOLLOW_MS;
    let seen: RuleStatus[] = [];
    const current = (s: Restarted) => seen.find((r) => r.id === s.id && (r.session ?? 0) >= s.session);
    while (Date.now() < deadline && !started.every((s) => current(s)?.phase === "mapped")) {
      await new Promise((resolve) => setTimeout(resolve, FOLLOW_POLL_MS));
      const got = await client.readStatusFile();
      if (got.kind === "json" && got.value && typeof got.value === "object") seen = (got.value as Status).rules ?? [];
    }
    const tr = (key: MessageKey, vars: Vars) => translate(langRef.current, key, vars);
    let variant: "success" | "info" | "warning" = "success";
    const lines = started.map((s) => {
      const name = rules.find((r) => r.id === s.id)?.name || s.id;
      const r = current(s);
      if (r?.phase === "mapped" && r.mapped) {
        if (r.mapped === s.saved) return tr("restart.same", { name, addr: r.mapped });
        if (variant === "success") variant = "info";
        return s.saved
          ? tr("restart.changed", { name, old: s.saved, addr: r.mapped })
          : tr("restart.first", { name, addr: r.mapped });
      }
      variant = "warning";
      return r?.phase === "failing" ? tr("restart.failing", { name, error: r.error }) : tr("restart.pending", { name });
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
  }, [client]);

  const saveConfig = useCallback(async (next: Config, clear: string[]): Promise<SaveOutcome> => {
    try {
      const reply = await call<SaveReply>("save", { config: stripMeta(next), clear });
      if (!reply.saved) return { saved: false, issues: reply.issues ?? [] };
      if (reply.reloaded === true) {
        notify({ title: translate(langRef.current, "save.done"), variant: "success" });
        if (reply.restarted?.length) void follow(reply.restarted, next.rules);
      } else if (reply.reloaded === false) {
        notify({ title: translate(langRef.current, "save.doneNotRunning"), variant: "success" });
      } else {
        notify({
          title: translate(langRef.current, "save.reloadFailed"),
          description: String(reply.reloaded ?? ""),
          variant: "warning",
        });
      }
      await reload();
      void refreshStatus();
      return { saved: true };
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
      return null;
    }
  }, [call, notify, follow, reload, refreshStatus, tError]);

  const openRuleEditor = useCallback((id: string) => {
    setEditRequest((prev) => ({ id, seq: (prev?.seq ?? 0) + 1 }));
    setTab("rules");
  }, []);

  const openNewRule = useCallback((draft: Rule) => {
    setEditRequest((prev) => ({ id: draft.id, draft, seq: (prev?.seq ?? 0) + 1 }));
    setTab("rules");
  }, []);

  const savedSecrets = useMemo(() => new Set(data?.secrets ?? []), [data]);

  const value = useMemo<AppContextValue>(() => ({
    lang, mode, overlays, tab, setTab, editRequest, openRuleEditor, openNewRule,
    data, config, savedSecrets, enabled, running, status, loadError, loginExpired,
    savingUi, uiError, changeLang, changeMode, call, reload, refreshStatus, setEnabled,
    saveConfig, t, tError, notify,
  }), [
    lang, mode, overlays, tab, editRequest, openRuleEditor, openNewRule, data, config, savedSecrets, enabled,
    running, status, loadError, loginExpired, savingUi, uiError, changeLang, changeMode, call,
    reload, refreshStatus, setEnabled, saveConfig, t, tError, notify,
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
