// What the network test (ui-rpc.md `nat_check`) says to the user.
import type { NatReport } from "./types.ts";

/** Can this network get and keep a public address? */
export type NetVerdict = "yes" | "no" | "unknown";

/**
 * The verdict for one protocol, from the mapping alone. `filtering` and the
 * NAT type built from it do not count: the test runs on the router, whose own
 * firewall drops the probes, so they say nothing about the internet side.
 * No report (the test failed) is `unknown`.
 */
export function netVerdict(report?: Pick<NatReport, "mapping">): NetVerdict {
  if (report?.mapping === "independent") return "yes";
  return report?.mapping === "dependent" ? "no" : "unknown";
}
