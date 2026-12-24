// The home page's logic without a browser: the one-sentence conclusion and the list of what needs the user.
import assert from "node:assert/strict";
import { test } from "node:test";
import { HOME, homeState, PROBLEMS } from "../src/core/format.ts";

const ADDR = "203.0.113.5:41001";
const step = (patch) => ({ id: "s", name: "", type: "http", stage: "sync", status: "ok", message: "", attempts: 1, ms: 5, ...patch });
const event = (steps, patch) => ({ seq: 1, rev: 0, time: 10, kind: "mapped", addr: ADDR, old: null, ok: true, steps, finished: 11, notice: "", ...patch });
const live = (id, patch) => ({
  id, enabled: true, proto: "tcp", phase: "mapped", mapped: ADDR, current: ADDR, since: 1, error: "", keepalive: "", dnat: null,
  target_ok: null, history: [ADDR], busy: false, last_event: null, ...patch,
});
const rule = (id, patch) => ({ id, name: id, enabled: true, steps: [], ...patch });
const statusOf = (rules, patch) => ({
  phase: "running", clock: true, now: 2, started: 1, rules,
  fw: { ok: true, message: "", warnings: [], checked: 1, forwards: 0, forward_dnat: true }, ...patch,
});
const UP = { enabled: true, running: true, live: true, lost: false };
/** The state of one rule called `qb` with this status. */
const one = (patch, config) => homeState(UP, statusOf([live("qb", patch)]), [rule("qb", config)]);
const codes = (state) => state.problems.map((p) => p.code);

const reached = { home: new Set(), problem: new Set() };
function check(state, code, header, n = 0) {
  assert.deepEqual([state.code, state.header, state.n], [code, header, n]);
  reached.home.add(state.code);
}
function needs(state, ...expected) {
  assert.deepEqual(codes(state), expected);
  assert.deepEqual([state.code, state.header, state.n], ["attention", "warning", expected.length]);
  reached.home.add(state.code);
  expected.forEach((c) => reached.problem.add(c));
}

test("the conclusion starts from the switch and the service", () => {
  const rules = [rule("qb")];
  const ok = statusOf([live("qb")]);
  check(homeState({ enabled: null, running: null, live: false, lost: false }, null, []), "reading", "unknown");
  check(homeState({ ...UP, enabled: false, running: false, live: false }, null, rules), "disabled", "disabled");
  // A failed stop: off in the config, still running.
  check(homeState({ ...UP, enabled: false }, ok, rules), "lingering", "warning");
  check(homeState({ ...UP, running: false, live: false }, ok, rules), "stopped", "error");
  check(homeState({ ...UP, live: false }, null, rules), "reading", "running");
  // A status the service did not confirm says nothing about the rules.
  check(homeState({ ...UP, live: false }, statusOf([live("qb", { phase: "failing" })]), rules), "reading", "running");
  check(homeState({ ...UP, live: false, lost: true }, ok, rules), "lost", "warning");
  check(homeState(UP, { ...ok, phase: "starting" }, rules), "starting", "running");
  check(homeState(UP, { ...ok, phase: "stopping" }, rules), "stopping", "running");
});

test("the conclusion counts the rules enabled in the config", () => {
  check(homeState(UP, statusOf([]), []), "empty", "running");
  check(homeState(UP, statusOf([live("qb", { enabled: false })]), [rule("qb", { enabled: false })]), "idle", "running");
  check(homeState(UP, statusOf([live("qb"), live("plex")]), [rule("qb"), rule("plex"), rule("off", { enabled: false })]), "ok", "running", 2);
  // Not mapped yet: still starting, just enabled, or saved a moment ago and not in the status.
  const waiting = [rule("qb"), rule("a"), rule("b"), rule("c")];
  const some = statusOf([live("qb"), live("a", { phase: "starting", current: null }), live("b", { enabled: false })]);
  check(homeState(UP, some, waiting), "connecting", "running", 3);
  // A problem comes before everything else, also without rules.
  needs(homeState(UP, statusOf([], { clock: false }), []), "clock");
});

test("problems of the plugin as a whole, each once, errors first", () => {
  const of = (patch) => homeState(UP, statusOf([live("qb")], patch), [rule("qb")]);
  const fw = (patch) => ({ fw: { ...statusOf([]).fw, ...patch } });
  needs(of(fw({ ok: false, message: "缺少跳转" })), "fw");
  needs(of(fw({ warnings: ["-A PREROUTING …"] })), "fwWarnings");
  needs(of(fw({ forward_dnat: false })), "forward");
  assert.equal(of(fw({ forward_dnat: null })).code, "ok", "unknown is not a problem");
  needs(of({ clock: false }), "clock");
  const persist = (patch) => ({ persist: { ok: true, message: "", degraded: "", ...patch } });
  needs(of(persist({ ok: false, message: "x" })), "persist");
  needs(of(persist({ degraded: "bad" })), "degraded");
  needs(of(persist({ ok: false, degraded: "bad", quarantine_failed: true })), "quarantine");
  const all = of({ ...fw({ ok: false, warnings: ["x"], forward_dnat: false }), clock: false });
  needs(all, "fw", "forward", "fwWarnings", "clock");
  assert.ok(all.problems.every((p) => p.rule === null));
});

test("problems of a rule: its address, then its last sync", () => {
  needs(one({ phase: "failing", current: null, error: "x" }), "failing");
  needs(one({ phase: "failing", current: null, down_since: 5 }), "down");
  needs(one({ phase: "conflict", conflict: "external", current: null }), "conflict");
  needs(one({ phase: "conflict", conflict: "self", current: null }), "conflictSelf");
  needs(one({ phase: "error", current: null, error: "x" }), "error");
  needs(one({ target_ok: false }), "target");
  needs(one({ keepalive: "x" }), "keepalive");
  // Without an address the device check and the keepalive are not news.
  needs(one({ phase: "failing", current: null, target_ok: false, keepalive: "x" }), "failing");
  needs(one({ quorum: { need: 1, servers: 1, warning: "x" } }), "quorum");

  const failed = (patch) => one({ last_event: event([step({ status: "failed", ...patch })], { ok: false }) });
  needs(failed({}), "sync");
  needs(failed({ type: "app", class: "auth" }), "auth");
  needs(failed({ type: "ssh", class: "auth" }), "sync");
  needs(failed({ type: "dnat", stage: "dnat", reason: "shadowed" }), "dnat");
  // An older address does not count: a newer sync is due.
  assert.equal(one({ last_event: event([step({ status: "failed" })], { ok: false, addr: "203.0.113.5:41009" }) }).code, "ok");
  needs(one({ trigger: "blocked:persist" }), "paused");
  // The failed save already says so.
  const blocked = statusOf([live("qb", { trigger: "blocked:persist" })], { persist: { ok: false, message: "x", degraded: "" } });
  needs(homeState(UP, blocked, [rule("qb")]), "persist");

  const skipped = (reason) => one({ last_event: event([step({ status: "skipped", reason })]) });
  needs(skipped("clock"), "skipped");
  needs(skipped("review"), "review");
  assert.equal(skipped("not_required").code, "ok");
  // A step for review counts before anything ran, and once.
  needs(one({}, { steps: [{ review: true }] }), "review");
  needs(one({ last_event: event([step({ status: "skipped", reason: "review" })]) }, { steps: [{ review: true }] }), "review");
  needs(homeState(UP, statusOf([]), [rule("qb", { steps: [{ review: true }] })]), "review");
  const notify = (patch) => one({ last_event: event([step({ type: "notify", stage: "notify", ...patch })]) });
  needs(notify({ status: "failed" }), "notice");
  needs(notify({ params: { sent: ["a"], failed: [{ id: "b", error: "x" }] } }), "notice");
  // Two causes are two things to do.
  needs(one({ target_ok: false, last_event: event([step({ status: "failed" })], { ok: false }) }), "sync", "target");
});

test("a disabled rule never counts; a problem names its rule and where to go", () => {
  const failing = live("qb", { phase: "failing", current: null });
  assert.equal(homeState(UP, statusOf([failing, live("plex")]), [rule("qb", { enabled: false }), rule("plex")]).code, "ok");
  const rules = [rule("plex"), rule("qb")];
  const [first, second] = homeState(UP, statusOf([failing, live("plex", { phase: "conflict", current: null })]), rules).problems;
  // In the order of the config.
  assert.deepEqual([first.rule, first.code, first.go, first.severity], [rules[0], "conflict", "edit", "error"]);
  assert.deepEqual([second.rule, second.code, second.go], [rules[1], "failing", "diagnostics"]);
});

test("the tests above reach every conclusion and every problem", () => {
  assert.deepEqual(Object.keys(HOME).filter((c) => !reached.home.has(c)), []);
  assert.deepEqual(Object.keys(PROBLEMS).filter((c) => !reached.problem.has(c)), []);
});
