// Adapted from heimdall (MIT): websrc/ui/rpc/transport.ts.
// One call (docs/dev/ui-rpc.md §1): upload the input as
// `ratatoskr_rpc_<rid>.req`, `POST /_api/` with `rpc:<rid>:<target>:<s|a>:<lang>`,
// then read `/_temp/ratatoskr_rpc_<rid>.json` until it is no longer `running`.
import type { UiLang } from "./types.ts";

export const SCRIPT = "ratatoskr_config.sh";
export const STATUS_FILE = "ratatoskr_status.json";

/** A failed call. `code` is translated by the page; `message` comes from the backend (Chinese). */
export class RpcError extends Error {
  readonly code: string;

  constructor(code: string, message?: string) {
    super(message ?? code);
    this.name = "RpcError";
    this.code = code;
  }
}

/** Codes the page translates; `backend` carries the backend's own message. */
export const BRIDGE_CODES = ["bridge_bad_request", "bridge_backend_missing", "bridge_crashed", "bridge_dbus"] as const;

export type GetOutcome = { kind: "json"; value: unknown } | { kind: "missing" } | { kind: "login" };

export interface Transport {
  /** Resolves to true when the router answered with its login page (session expired). */
  post(body: unknown, timeoutMs: number): Promise<boolean>;
  /** A missing, half-written or unreadable file is `missing`, never an exception. */
  get(name: string, signal?: AbortSignal): Promise<GetOutcome>;
  upload(name: string, body: string, timeoutMs: number): Promise<void>;
}

/** The login page instead of a script reply. */
export function looksLikeHtml(text: string): boolean {
  return /^\s*</.test(text);
}

/** `POST /_api/` reply that means the session expired: HTML or `{"result": -403}`. */
export function postMeansLogin(text: string): boolean {
  if (looksLikeHtml(text)) return true;
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return false;
  }
  if (typeof value !== "object" || value === null || !("result" in value)) return false;
  const result = (value as { result: unknown }).result;
  return result === -403 || result === "-403";
}

const HEADERS = { "X-Requested-With": "XMLHttpRequest" };

export function fetchTransport(): Transport {
  return {
    async post(body, timeoutMs) {
      const deadline = AbortSignal.timeout(timeoutMs);
      let text: string;
      try {
        const response = await fetch("/_api/", {
          method: "POST",
          cache: "no-store",
          headers: { ...HEADERS, "Content-Type": "application/x-www-form-urlencoded; charset=UTF-8" },
          body: JSON.stringify(body),
          signal: deadline,
        });
        text = await response.text();
        if (postMeansLogin(text)) return true;
        if (!response.ok) throw new RpcError("http_error", `HTTP ${response.status}`);
      } catch (error) {
        if (error instanceof RpcError) throw error;
        throw new RpcError(deadline.aborted ? "timeout" : "network_error");
      }
      return false;
    },

    async get(name, signal) {
      try {
        const response = await fetch(`/_temp/${name}`, { cache: "no-store", headers: HEADERS, signal });
        if (!response.ok) return { kind: "missing" };
        const text = await response.text();
        if (looksLikeHtml(text)) return { kind: "login" };
        return { kind: "json", value: JSON.parse(text) };
      } catch {
        return { kind: "missing" };
      }
    },

    async upload(name, body, timeoutMs) {
      const form = new FormData();
      form.append(name, new Blob([body], { type: "text/plain" }), name);
      try {
        const response = await fetch("/_upload", {
          method: "POST",
          cache: "no-store",
          headers: HEADERS,
          body: form,
          signal: AbortSignal.timeout(timeoutMs),
        });
        if (!response.ok) throw new RpcError("upload_failed", `HTTP ${response.status}`);
      } catch (error) {
        if (error instanceof RpcError) throw error;
        throw new RpcError("upload_failed");
      }
    },
  };
}

/** 12 random `[a-z0-9]` characters. */
export function newRid(random: () => number = Math.random): string {
  const alphabet = "abcdefghijklmnopqrstuvwxyz0123456789";
  let rid = "";
  for (let i = 0; i < 12; i++) rid += alphabet[Math.floor(random() * alphabet.length)];
  return rid;
}

/** The `params[0]` string for one call. */
export function rpcParam(rid: string, target: string, async: boolean, lang: UiLang): string {
  return `rpc:${rid}:${target}:${async ? "a" : "s"}:${lang === "en" ? "en" : "zh"}`;
}

/** What a result file means: keep waiting, a result, or an error. */
export function readEnvelope(
  value: unknown,
  rid: string,
): { state: "wait"; progress?: unknown } | { state: "done"; data: unknown } {
  if (typeof value !== "object" || value === null) return { state: "wait" };
  const env = value as { rid?: unknown; state?: unknown; data?: unknown; error?: { message?: unknown; code?: unknown } };
  if (env.rid !== undefined && env.rid !== rid) return { state: "wait" };
  // A long call may report what it has so far (`plex_link`: the PIN).
  if (env.state === "running") return env.data === undefined ? { state: "wait" } : { state: "wait", progress: env.data };
  if (env.state === "done") return { state: "done", data: env.data ?? null };
  if (env.state === "error") {
    const code = typeof env.error?.code === "string" ? env.error.code : "";
    const message = typeof env.error?.message === "string" ? env.error.message : "";
    if (code) throw new RpcError(code, message || undefined);
    throw new RpcError("backend", message || undefined);
  }
  return { state: "wait" };
}

export interface CallOptions {
  async?: boolean;
  /** Overall deadline for the result, in ms. */
  timeoutMs?: number;
  lang?: UiLang;
  signal?: AbortSignal;
  /** Data a running async call reports before its result. */
  onProgress?: (data: unknown) => void;
}

export interface Client {
  call<T>(target: string, input?: unknown, options?: CallOptions): Promise<T>;
  readStatusFile(): Promise<GetOutcome>;
}

/** Why `signal` aborted: the call's deadline or the caller. */
const reasonOf = (signal: AbortSignal) => (signal.reason instanceof RpcError ? signal.reason : new RpcError("aborted"));

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    if (signal.aborted) return reject(reasonOf(signal));
    const timer = setTimeout(resolve, ms);
    signal.addEventListener("abort", () => {
      clearTimeout(timer);
      reject(reasonOf(signal));
    }, { once: true });
  });

/** Settles like `promise`, or rejects once `signal` aborts, whichever is first. */
function bounded<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(reasonOf(signal));
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(reasonOf(signal));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
  });
}

export function createClient(
  transport: Transport = fetchTransport(),
  { pollMs = 1000, syncPollMs = 250, now = () => Date.now(), random = Math.random } = {},
): Client {
  let seq = Math.floor(random() * 1e6);

  async function call<T>(target: string, input?: unknown, options: CallOptions = {}): Promise<T> {
    const { async = false, lang = "zh-CN", signal, onProgress } = options;
    const timeoutMs = options.timeoutMs ?? (async ? 120_000 : 60_000);
    const rid = newRid(random);
    const deadline = now() + timeoutMs;
    // Every step stops at the deadline or when the caller aborts, even if
    // the router never answers.
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(new RpcError("timeout")), timeoutMs);
    const cancel = () => stop.abort(new RpcError("aborted"));
    if (signal?.aborted) cancel();
    else signal?.addEventListener("abort", cancel, { once: true });
    try {
      if (input !== undefined) {
        await bounded(transport.upload(`ratatoskr_rpc_${rid}.req`, JSON.stringify(input), 15_000), stop.signal);
      }
      seq = (seq + 1) % 1e9;
      const login = await bounded(
        transport.post(
          { id: seq, method: SCRIPT, params: [rpcParam(rid, target, async, lang)], fields: {} },
          async ? 15_000 : Math.max(1000, timeoutMs),
        ),
        stop.signal,
      );
      if (login) throw new RpcError("login_expired");
      // Sync calls have written their result before the POST returned; a short
      // retry covers a slow file system. Async calls poll once a second.
      const interval = async ? pollMs : syncPollMs;
      for (;;) {
        const got = await bounded(transport.get(`ratatoskr_rpc_${rid}.json`, stop.signal), stop.signal);
        if (got.kind === "login") throw new RpcError("login_expired");
        if (got.kind === "json") {
          const env = readEnvelope(got.value, rid);
          if (env.state === "done") return env.data as T;
          if (env.progress !== undefined) onProgress?.(env.progress);
        }
        if (now() >= deadline) throw new RpcError("timeout");
        await sleep(interval, stop.signal);
      }
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener("abort", cancel);
    }
  }

  return {
    call,
    readStatusFile: () => transport.get(STATUS_FILE),
  };
}
