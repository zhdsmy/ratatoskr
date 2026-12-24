import { useState } from "react";
import { useApp } from "../../app/context";

/** Runs one action at a time, says how it went and reads the status again; `pending` is the key of the one on its way. */
export function useAction() {
  const { call, refreshStatus, notify, tError } = useApp();
  const [pending, setPending] = useState<string | null>(null);
  async function run(key: string, target: string, input: unknown, done: string) {
    setPending(key);
    try {
      await call(target, input);
      notify({ title: done, variant: "success" });
    } catch (err) {
      notify({ title: tError(err), variant: "error" });
    } finally {
      setPending(null);
      void refreshStatus();
    }
  }
  return { pending, run };
}
