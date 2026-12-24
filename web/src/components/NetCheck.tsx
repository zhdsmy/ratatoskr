// The network test: can this network get a public address? The first-run
// guide and the Diagnostics page run the same test and show the same result.
import { Badge } from "@cloudflare/kumo/components/badge";
import { useApp } from "../app/context";
import type { BadgeVariant } from "../core/format";
import { netVerdict, type NetVerdict } from "../core/net";
import { shared } from "../core/shared";
import type { NatReport, Proto } from "../core/types";
import { Running } from "./Running";

interface NetResult {
  proto: Proto;
  report?: NatReport;
  /** Why there is no report. */
  error?: unknown;
}

const net = shared<{ running: Proto | null; results: NetResult[] }>({ running: null, results: [] });

/** The last test, and `run` to start one: TCP then UDP from a free port, or what the caller names. */
export function useNetCheck() {
  const { call } = useApp();
  const state = net.use();
  async function run(protos: Proto[] = ["tcp", "udp"], port = 0) {
    if (net.get().running) return;
    let results: NetResult[] = [];
    for (const proto of protos) {
      net.set({ running: proto, results });
      const result: NetResult = { proto };
      try {
        result.report = await call<NatReport>("nat_check", { proto, port }, { async: true, timeoutMs: 180_000 });
      } catch (error) {
        result.error = error;
      }
      results = [...results, result];
    }
    net.set({ running: null, results });
  }
  return { ...state, run };
}

const VERDICTS: Array<[NetVerdict, BadgeVariant]> = [["no", "error"], ["unknown", "warning"], ["yes", "success"]];

/** What the last test found: each verdict, the protocols it is for, and what to do next. */
export function NetVerdicts() {
  const { t, tError } = useApp();
  const { running, results } = useNetCheck();
  if (!running && results.length === 0) return null;
  return (
    <div role="status" className="grid gap-3">
      {VERDICTS.map(([verdict, variant]) => {
        const found = results.filter((r) => netVerdict(r.report) === verdict);
        if (found.length === 0) return null;
        return (
          <div key={verdict} className="grid gap-1 text-sm">
            <span className="flex flex-wrap items-center gap-2">
              <Badge variant={variant}>{t(`net.${verdict}`)}</Badge>
              {found.map((r) => (
                <span key={r.proto} className="text-kumo-strong">{t(`net.${r.proto}`)}</span>
              ))}
            </span>
            {/* Both protocols often fail for the same reason. */}
            {[...new Set(found.flatMap((r) => (r.error === undefined ? [] : tError(r.error))))].map((text) => (
              <span key={text} className="text-kumo-danger">{text}</span>
            ))}
            <span className="text-kumo-subtle">{t(`net.${verdict}Desc`)}</span>
          </div>
        );
      })}
      {running && <Running label={t("net.running", { proto: running.toUpperCase() })} />}
    </div>
  );
}
