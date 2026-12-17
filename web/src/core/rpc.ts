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

/** Codes of the bridge script (ui-rpc.md §1). */
export const BRIDGE_CODES = [
  "bridge_bad_request",
  "bridge_backend_missing",
  "bridge_crashed",
  "bridge_dbus",
  "bridge_io",
  "bridge_maintenance",
] as const;

export type GetOutcome = { kind: "json"; value: unknown } | { kind: "missing" } | { kind: "login" };

export interface Transport {
  /** Resolves to true when the router answered with its login page (session expired). */
  post(body: unknown, timeoutMs: number, signal?: AbortSignal): Promise<boolean>;
  /** A missing, half-written or unreadable file is `missing`, never an exception. */
  get(name: string, signal?: AbortSignal): Promise<GetOutcome>;
  upload(name: string, body: string, timeoutMs: number, signal?: AbortSignal): Promise<void>;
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

/** Aborts when either signal does; `AbortSignal.any` where the browser has it. */
function either(a: AbortSignal, b: AbortSignal): AbortSignal {
  if (typeof AbortSignal.any === "function") return AbortSignal.any([a, b]);
  const both = new AbortController();
  const stop = (s: AbortSignal) => () => both.abort(s.reason);
  if (a.aborted || b.aborted) both.abort(a.aborted ? a.reason : b.reason);
  else {
    a.addEventListener("abort", stop(a), { once: true });
    b.addEventListener("abort", stop(b), { once: true });
  }
  return both.signal;
}

/** The request's own deadline, joined with the caller's signal when there is one. */
function withDeadline(timeoutMs: number, signal?: AbortSignal): { signal: AbortSignal; timedOut: () => boolean } {
  const deadline = AbortSignal.timeout(timeoutMs);
  return { signal: signal ? either(deadline, signal) : deadline, timedOut: () => deadline.aborted };
}

export function fetchTransport(): Transport {
  return {
    async post(body, timeoutMs, signal) {
      const stop = withDeadline(timeoutMs, signal);
      let text: string;
      try {
        const response = await fetch("/_api/", {
          method: "POST",
          cache: "no-store",
          headers: { ...HEADERS, "Content-Type": "application/x-www-form-urlencoded; charset=UTF-8" },
          body: JSON.stringify(body),
          signal: stop.signal,
        });
        text = await response.text();
        if (postMeansLogin(text)) return true;
        if (!response.ok) throw new RpcError("http_error", `HTTP ${response.status}`);
      } catch (error) {
        if (error instanceof RpcError) throw error;
        if (stop.timedOut()) throw new RpcError("timeout");
        throw new RpcError(signal?.aborted ? "aborted" : "network_error");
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

    async upload(name, body, timeoutMs, signal) {
      const form = new FormData();
      form.append(name, new Blob([body], { type: "text/plain" }), name);
      const stop = withDeadline(timeoutMs, signal);
      try {
        const response = await fetch("/_upload", {
          method: "POST",
          cache: "no-store",
          headers: HEADERS,
          body: form,
          signal: stop.signal,
        });
        if (!response.ok) throw new RpcError("upload_failed", `HTTP ${response.status}`);
      } catch (error) {
        if (error instanceof RpcError) throw error;
        if (signal?.aborted && !stop.timedOut()) throw new RpcError("aborted");
        throw new RpcError("upload_failed");
      }
    },
  };
}

const ALPHABET = "abcdefghijklmnopqrstuvwxyz0123456789";

/** Fills `out` with random bytes; the browser's CSPRNG by default. */
export type RandomBytes = (out: Uint8Array<ArrayBuffer>) => Uint8Array;
const cryptoBytes: RandomBytes = (out) => crypto.getRandomValues(out);

/** 12 random `[a-z0-9]` characters, without modulo bias. */
export function newRid(bytes: RandomBytes = cryptoBytes): string {
  let rid = "";
  // 252 = 36 * 7: bytes at or above it would favour the first letters.
  while (rid.length < 12) {
    for (const b of bytes(new Uint8Array(16))) {
      if (b < 252 && rid.length < 12) rid += ALPHABET[b % 36];
    }
  }
  return rid;
}

/** The `params[0]` string for one call. */
export function rpcParam(rid: string, target: string, async: boolean, lang: UiLang): string {
  return `rpc:${rid}:${target}:${async ? "a" : "s"}:${lang === "en" ? "en" : "zh"}`;
}

/**
 * What a result file means: keep waiting, a result, or an error. Only an
 * envelope of version 1 for this `rid` and `target` counts; anything else is
 * a file that is not ours (yet), so the caller keeps waiting until its deadline.
 */
export function readEnvelope(
  value: unknown,
  rid: string,
  target: string,
): { state: "wait"; progress?: unknown } | { state: "done"; data: unknown } {
  if (typeof value !== "object" || value === null) return { state: "wait" };
  const env = value as {
    v?: unknown;
    rid?: unknown;
    target?: unknown;
    state?: unknown;
    data?: unknown;
    error?: { message?: unknown; code?: unknown };
  };
  if (env.v !== 1 || !rid || env.rid !== rid || !target || env.target !== target) return { state: "wait" };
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
  /** Reads the status file; gives up at the deadline or when `signal` aborts. */
  readStatusFile(signal?: AbortSignal, timeoutMs?: number): Promise<GetOutcome>;
}

/** Why `signal` aborted: the call's deadline or the caller. */
const reasonOf = (signal: AbortSignal) => (signal.reason instanceof RpcError ? signal.reason : new RpcError("aborted"));

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    if (signal.aborted) return reject(reasonOf(signal));
    const onAbort = () => {
      clearTimeout(timer);
      reject(reasonOf(signal));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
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

/** A starting value for the `/_api/` request id. */
function firstSeq(bytes: RandomBytes): number {
  const b = bytes(new Uint8Array(3));
  return ((b[0] << 16) | (b[1] << 8) | b[2]) % 1e6;
}

export function createClient(
  transport: Transport = fetchTransport(),
  { pollMs = 1000, syncPollMs = 250, now = () => Date.now(), bytes = cryptoBytes } = {},
): Client {
  let seq = firstSeq(bytes);

  async function call<T>(target: string, input?: unknown, options: CallOptions = {}): Promise<T> {
    const { async = false, lang = "zh-CN", signal, onProgress } = options;
    // An aborted caller sends nothing.
    if (signal?.aborted) throw new RpcError("aborted");
    const timeoutMs = options.timeoutMs ?? (async ? 120_000 : 60_000);
    const rid = newRid(bytes);
    const deadline = now() + timeoutMs;
    // Every step stops at the deadline or when the caller aborts, even if
    // the router never answers.
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(new RpcError("timeout")), timeoutMs);
    const cancel = () => stop.abort(new RpcError("aborted"));
    signal?.addEventListener("abort", cancel, { once: true });
    try {
      if (input !== undefined) {
        await bounded(transport.upload(`ratatoskr_rpc_${rid}.req`, JSON.stringify(input), 15_000, stop.signal), stop.signal);
      }
      seq = (seq + 1) % 1e9;
      const login = await bounded(
        transport.post(
          { id: seq, method: SCRIPT, params: [rpcParam(rid, target, async, lang)], fields: {} },
          async ? 15_000 : Math.max(1000, timeoutMs),
          stop.signal,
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
          const env = readEnvelope(got.value, rid, target);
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

  async function readStatusFile(signal?: AbortSignal, timeoutMs = 8000): Promise<GetOutcome> {
    if (signal?.aborted) throw new RpcError("aborted");
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(new RpcError("timeout")), timeoutMs);
    const cancel = () => stop.abort(new RpcError("aborted"));
    signal?.addEventListener("abort", cancel, { once: true });
    try {
      return await bounded(transport.get(STATUS_FILE, stop.signal), stop.signal);
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener("abort", cancel);
    }
  }

  return { call, readStatusFile };
}
