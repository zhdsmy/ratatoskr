// A value several components share for as long as the page is open.
import { useSyncExternalStore } from "react";

export function shared<T>(value: T) {
  const listeners = new Set<() => void>();
  const get = () => value;
  const subscribe = (fn: () => void) => {
    listeners.add(fn);
    return () => {
      listeners.delete(fn);
    };
  };
  return {
    get,
    set: (next: T) => {
      value = next;
      for (const fn of listeners) fn();
    },
    /** The current value; the component renders again when it changes. */
    use: () => useSyncExternalStore(subscribe, get),
  };
}
