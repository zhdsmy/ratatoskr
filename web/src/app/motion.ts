// Whether the flow diagram moves: the page's motion switch (kept in this
// browser), the system's reduced-motion setting, and page visibility.
import { useSyncExternalStore } from "react";

const KEY = "ratatoskr.motion";
const REDUCED = "(prefers-reduced-motion: reduce)";
const listeners = new Set<() => void>();
// Used when the browser blocks storage: the switch then lasts until a reload.
let fallback = true;

function query(): MediaQueryList | null {
  return typeof window.matchMedia === "function" ? window.matchMedia(REDUCED) : null;
}

function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  const mq = query();
  mq?.addEventListener("change", fn);
  document.addEventListener("visibilitychange", fn);
  return () => {
    listeners.delete(fn);
    mq?.removeEventListener("change", fn);
    document.removeEventListener("visibilitychange", fn);
  };
}

function stored(): boolean {
  try {
    return window.localStorage.getItem(KEY) !== "off";
  } catch {
    return fallback;
  }
}

// A string, so React compares snapshots by value.
function snapshot(): string {
  return [stored(), query()?.matches ?? false, document.visibilityState !== "hidden"].map(Number).join("");
}

export interface Motion {
  /** The page's switch. */
  on: boolean;
  /** The system asks for reduced motion. */
  reduced: boolean;
  /** Particles move and replays start by themselves. */
  active: boolean;
  set: (on: boolean) => void;
}

export function useMotion(): Motion {
  const [on, reduced, visible] = useSyncExternalStore(subscribe, snapshot).split("").map((c) => c === "1");
  return {
    on,
    reduced,
    active: on && !reduced && visible,
    set: (next) => {
      fallback = next;
      try {
        if (next) window.localStorage.removeItem(KEY);
        else window.localStorage.setItem(KEY, "off");
      } catch {
        // Blocked: `fallback` keeps it.
      }
      for (const fn of listeners) fn();
    },
  };
}
