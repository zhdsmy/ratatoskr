import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createPreviewServer, forUi, mergeSecrets, scrub, secretSlots, validate as previewValidate } from "../preview/server.mjs";
import {
  RpcError,
  createClient,
  newRid,
  postMeansLogin,
  readEnvelope,
  rpcParam,
} from "../src/core/rpc.ts";
import {
  annotate,
  appAuth,
  appRefs,
  carryKeys,
  channelImpact,
  channelRefs,
  freshList,
  hasInvalidNumber,
  appSecrets,
  isLanIpv4,
  ruleFromApp,
  urlHostPort,
  channelNames,
  channelSecrets,
  clearList,
  differs,
  dnatForApp,
  endpoint,
  fieldIssues,
  headerRows,
  KEEPALIVE_PORT,
  splitHostPort,
  STUN_PORT,
  unmarkedWebhook,
  issuesUnder,
  lines,
  moveStep,
  newRule,
  newStep,
  receiverChanges,
  renameChannel,
  restartedRules,
  secretState,
  slugify,
  stepSecrets,
  stripMeta,
  uniqueId,
  unclaimed,
  withAuth,
  withCustomType,
} from "../src/core/config.ts";
import {
  eventKey,
  headerState,
  isStatus,
  loadGate,
  newerEvent,
  newerSnapshot,
  olderEvents,
  runSummary,
  shownAddress,
  splitAddr,
  statusWarnings,
} from "../src/core/format.ts";
import { translateError } from "../src/i18n/index.ts";

// ---- rpc -------------------------------------------------------------------

test("postMeansLogin detects the login page and -403", () => {
  assert.equal(postMeansLogin("<!doctype html><title>Login</title>"), true);
  assert.equal(postMeansLogin('{"result": -403}'), true);
  assert.equal(postMeansLogin('{"result": "-403"}'), true);
  assert.equal(postMeansLogin('{"result": 17}'), false);
  assert.equal(postMeansLogin("not json"), false);
});

test("rpcParam and newRid follow the bridge format", () => {
  const rid = newRid((out) => out.fill(7));
  assert.equal(rid, "hhhhhhhhhhhh");
  assert.equal(rpcParam(rid, "load", false, "zh-CN"), `rpc:${rid}:load:s:zh`);
  assert.equal(rpcParam(rid, "doctor", true, "en"), `rpc:${rid}:doctor:a:en`);
  // Bytes 252-255 would favour the first letters, so they are dropped.
  let n = 0;
  assert.equal(newRid((out) => out.fill(n++ === 0 ? 255 : 36)), "aaaaaaaaaaaa");
  assert.match(newRid(), /^[a-z0-9]{12}$/);
});

test("readEnvelope waits, returns data, and maps errors", () => {
  const env = (extra) => ({ v: 1, rid: "a", target: "load", ...extra });
  assert.deepEqual(readEnvelope(env({ state: "running" }), "a", "load"), { state: "wait" });
  assert.deepEqual(readEnvelope(env({ state: "done", data: { x: 1 } }), "a", "load"), { state: "done", data: { x: 1 } });
  assert.deepEqual(readEnvelope(env({ state: "done" }), "a", "load"), { state: "done", data: null });
  // Not ours: another rid, another target, another version, or no version.
  assert.deepEqual(readEnvelope(env({ rid: "b", state: "done", data: 1 }), "a", "load"), { state: "wait" });
  assert.deepEqual(readEnvelope(env({ target: "save", state: "done", data: 1 }), "a", "load"), { state: "wait" });
  assert.deepEqual(readEnvelope(env({ v: 2, state: "done", data: 1 }), "a", "load"), { state: "wait" });
  assert.deepEqual(readEnvelope({ rid: "a", target: "load", state: "done", data: 1 }, "a", "load"), { state: "wait" });
  assert.deepEqual(readEnvelope(null, "a", "load"), { state: "wait" });
  assert.throws(
    () => readEnvelope(env({ state: "error", error: { message: "守护进程未运行" } }), "a", "load"),
    (e) => e instanceof RpcError && e.code === "backend" && e.message === "守护进程未运行",
  );
  assert.throws(
    () => readEnvelope(env({ state: "error", error: { code: "bridge_crashed" } }), "a", "load"),
    (e) => e instanceof RpcError && e.code === "bridge_crashed",
  );
});

test("translateError uses the code, else the backend's explanation", () => {
  assert.equal(translateError("en", "bridge_maintenance"), "Install or uninstall in progress. Try later");
  assert.equal(translateError("zh-CN", "daemon", "守护进程报错"), "守护进程报错");
  assert.equal(translateError("en", "nope"), "Unknown error (nope)");
});

function fakeTransport(script) {
  const log = { uploads: [], posts: [], gets: 0 };
  return {
    log,
    transport: {
      async upload(name, body) {
        log.uploads.push([name, body]);
      },
      async post(body) {
        log.posts.push(body);
        return script.login === true;
      },
      async get(name) {
        log.gets += 1;
        return script.get(name, log.gets);
      },
    },
  };
}

test("createClient uploads input, posts the param and polls until done", async () => {
  let rid = "";
  const { transport, log } = fakeTransport({
    get(name, n) {
      rid = /ratatoskr_rpc_([a-z0-9]{12})\.json/.exec(name)[1];
      if (n === 1) return { kind: "missing" };
      if (n === 2) return { kind: "json", value: { v: 1, rid, target: "doctor", state: "running" } };
      // A stale envelope of another target is not this call's result.
      if (n === 3) return { kind: "json", value: { v: 1, rid, target: "load", state: "done", data: "no" } };
      return { kind: "json", value: { v: 1, rid, target: "doctor", state: "done", data: { ok: true } } };
    },
  });
  const client = createClient(transport, { pollMs: 1, syncPollMs: 1 });
  const data = await client.call("doctor", { a: 1 }, { async: true, lang: "en" });
  assert.deepEqual(data, { ok: true });
  assert.equal(log.uploads.length, 1);
  assert.equal(log.uploads[0][0], `ratatoskr_rpc_${rid}.req`);
  assert.equal(log.uploads[0][1], '{"a":1}');
  assert.equal(log.posts[0].method, "ratatoskr_config.sh");
  assert.deepEqual(log.posts[0].params, [`rpc:${rid}:doctor:a:en`]);
  assert.deepEqual(log.posts[0].fields, {});
});

test("createClient reports progress of a running call", async () => {
  const { transport } = fakeTransport({
    get(name, n) {
      const rid = /_([a-z0-9]{12})\.json/.exec(name)[1];
      const target = "plex_link";
      if (n === 1) return { kind: "json", value: { v: 1, rid, target, state: "running" } };
      if (n < 4) return { kind: "json", value: { v: 1, rid, target, state: "running", data: { code: `C${n}` } } };
      return { kind: "json", value: { v: 1, rid, target, state: "done", data: { linked: true } } };
    },
  });
  const seen = [];
  const data = await createClient(transport, { pollMs: 1 }).call("plex_link", { app: "plex" }, {
    async: true,
    onProgress: (p) => seen.push(p.code),
  });
  assert.deepEqual(data, { linked: true });
  assert.deepEqual(seen, ["C2", "C3"]);
});

test("createClient stops polling when aborted", async () => {
  const { transport } = fakeTransport({ get: () => ({ kind: "missing" }) });
  const stop = new AbortController();
  const pending = createClient(transport, { pollMs: 5 }).call("plex_link", undefined, { async: true, signal: stop.signal });
  setTimeout(() => stop.abort(), 20);
  await assert.rejects(pending, (e) => e.code === "aborted");
});

test("an aborted call sends nothing and the transport sees the signal", async () => {
  const { transport, log } = fakeTransport({ get: () => ({ kind: "missing" }) });
  const stop = new AbortController();
  stop.abort();
  await assert.rejects(createClient(transport).call("save", { a: 1 }, { signal: stop.signal }), (e) => e.code === "aborted");
  assert.deepEqual([log.uploads.length, log.posts.length, log.gets], [0, 0, 0]);

  let seen = null;
  const hung = {
    upload: (_name, _body, _ms, signal) => {
      seen = signal;
      return new Promise(() => {});
    },
    post: async () => false,
    get: async () => ({ kind: "missing" }),
  };
  const later = new AbortController();
  const pending = createClient(hung).call("save", { a: 1 }, { signal: later.signal });
  setTimeout(() => later.abort(), 10);
  await assert.rejects(pending, (e) => e.code === "aborted");
  assert.equal(seen?.aborted, true, "the upload is cancelled too");
});

test("createClient skips the upload without input", async () => {
  const { transport, log } = fakeTransport({
    get: (name) => ({ kind: "json", value: { v: 1, target: "status", state: "done", rid: /_([a-z0-9]{12})\.json/.exec(name)[1], data: 5 } }),
  });
  assert.equal(await createClient(transport, { syncPollMs: 1 }).call("status"), 5);
  assert.equal(log.uploads.length, 0);
});

test("createClient reports login expiry from POST and GET", async () => {
  const post = fakeTransport({ login: true, get: () => ({ kind: "missing" }) });
  await assert.rejects(createClient(post.transport).call("load"), (e) => e.code === "login_expired");
  const get = fakeTransport({ get: () => ({ kind: "login" }) });
  await assert.rejects(createClient(get.transport).call("load"), (e) => e.code === "login_expired");
});

test("createClient times out when the result never arrives", async () => {
  let clock = 0;
  const { transport } = fakeTransport({ get: () => ({ kind: "missing" }) });
  const client = createClient(transport, { syncPollMs: 1, now: () => (clock += 400) });
  await assert.rejects(client.call("load", undefined, { timeoutMs: 1000 }), (e) => e.code === "timeout");
});

test("createClient times out while a read hangs or answers too late", async () => {
  const hang = fakeTransport({ get: () => new Promise(() => {}) });
  const started = Date.now();
  await assert.rejects(createClient(hang.transport).call("load", undefined, { timeoutMs: 20 }), (e) => e.code === "timeout");
  assert.ok(Date.now() - started < 1000, "the deadline ends a hung read");

  const late = fakeTransport({
    get: (name) =>
      new Promise((resolve) =>
        setTimeout(() => resolve({ kind: "json", value: { v: 1, target: "load", state: "done", rid: /_([a-z0-9]{12})\.json/.exec(name)[1], data: 1 } }), 100),
      ),
  });
  await assert.rejects(createClient(late.transport).call("load", undefined, { timeoutMs: 20 }), (e) => e.code === "timeout");

  const stop = new AbortController();
  const pending = createClient(hang.transport).call("load", undefined, { signal: stop.signal });
  setTimeout(() => stop.abort(), 10);
  await assert.rejects(pending, (e) => e.code === "aborted");
});

// ---- config helpers -------------------------------------------------------------

function sampleConfig() {
  return {
    schema: 2,
    general: { wan_interface: "", stun_servers: ["stun.example.net:3478"], keepalive_hosts: [], validate: true },
    notify: {
      channels: ["bark"], failure: true, down: true, up: true, down_after: 300,
      templates: { success: { title: "", body: "" }, failure: { title: "", body: "" }, down: { title: "", body: "" }, up: { title: "", body: "" } },
    },
    apps: [
      { id: "qb", name: "qBittorrent", type: "qbittorrent", url: "http://192.168.77.10:8080", api_key: "", username: "admin", password: "", interval: 600 },
      { id: "plex", name: "Plex", type: "plex", url: "http://192.168.77.20:32400", token: "", device_key: "", interval: 600 },
      { id: "ds", name: "", type: "downloadstation", url: "https://nas.example.com", username: "r", password: "", tls_name: "", fingerprint: "", interval: 1800 },
    ],
    channels: [
      { id: "bark", name: "", type: "bark", server: "https://api.day.app", key: "", group: "", sound: "", level: "", copy: "", icon: "" },
      {
        id: "hook", name: "", type: "webhook", url: "", method: "POST", body: "",
        headers: [{ name: "Authorization", value: "", secret: true }, { name: "X-Plain", value: "1", secret: false }],
      },
    ],
    rules: [
      {
        id: "qb", name: "qB", enabled: true, proto: "tcp", local_port: 41000, interface: "",
        stun_servers: [], keepalive_hosts: [], keepalive_interval: 25, probe_interval: 300, timeout: 3, retry_interval: 10,
        dnat: { mode: "none", host: "", port: 0 },
        note: "",
        alerts: { mode: "custom", channels: ["bark", "hook"] },
        steps: [
          { id: "gist", name: "", type: "gist", enabled: true, stage: "publish", stop_on_failure: false, retries: 2, timeout: 20, review: false, gist_id: "a", token: "", file: "f", content: "", secret: "" },
        ],
      },
    ],
  };
}

test("slugify and uniqueId build valid IDs", () => {
  assert.equal(slugify("qBittorrent Web"), "qbittorrent-web");
  assert.equal(slugify("游戏主机"), "");
  assert.equal(slugify("--A__b--"), "a__b");
  assert.equal(slugify("x".repeat(40)).length, 32);
  assert.equal(uniqueId("", ["rule"], "rule"), "rule-2");
  assert.equal(uniqueId("qb", ["qb", "qb-2"], "rule"), "qb-3");
  assert.equal(uniqueId("y".repeat(32), ["y".repeat(32)], "rule"), "y".repeat(30) + "-2");
});

test("newRule picks a free port and stays disabled", () => {
  const rule = newRule(sampleConfig());
  assert.equal(rule.local_port, 41001);
  assert.equal(rule.enabled, false);
  assert.equal(rule.id, "rule");
  assert.deepEqual(rule.alerts, { mode: "global", channels: [] });
  // With default channels, a new rule starts with a notify step on them.
  assert.equal(rule.steps.length, 1);
  assert.equal(rule.steps[0].type, "notify");
  assert.equal(rule.steps[0].channel, "");
  const none = newRule({ ...sampleConfig(), notify: { ...sampleConfig().notify, channels: [] } });
  assert.deepEqual(none.steps, []);

  const step = newStep("notify", "sync", ["notify"], "bark");
  assert.equal(step.id, "notify-2");
  assert.equal(step.channel, "bark");
  assert.equal(step.stage, "notify", "built-in steps keep their own stage");
  assert.equal(newStep("gist", "sync", []).stage, "publish");
  assert.equal(newStep("app", "sync", [], "qb").stop_on_failure, true);
  assert.equal(newStep("app", "publish", [], "plex").stop_on_failure, false);
});

test("custom steps change type and move within their stage", () => {
  const http = { ...newStep("http", "sync", []), id: "hook", name: "Hook", retries: 4 };
  const ssh = withCustomType(http, "ssh");
  assert.equal(ssh.type, "ssh");
  assert.equal(ssh.id, "hook");
  assert.equal(ssh.name, "Hook");
  assert.equal(ssh.stage, "sync");
  assert.equal(ssh.retries, 4);
  assert.equal(ssh.url, undefined);
  assert.equal(withCustomType(http, "http"), http);

  const steps = [
    { ...newStep("http", "sync", []), id: "a" },
    { ...newStep("notify", "notify", []), id: "n" },
    { ...newStep("http", "sync", []), id: "b" },
  ];
  assert.deepEqual(moveStep(steps, 0, 1).map((s) => s.id), ["b", "n", "a"], "past the notify step to the next sync step");
  assert.equal(moveStep(steps, 2, 1), steps, "nothing below in its stage");
});

test("renameChannel follows a channel everywhere it is chosen", () => {
  const cfg = sampleConfig();
  cfg.rules[0].steps.push({ ...newStep("notify", "notify", []), channel: "bark" });
  const renamed = renameChannel(cfg, "bark", "phone");
  assert.deepEqual(renamed.notify.channels, ["phone"]);
  assert.deepEqual(renamed.rules[0].alerts.channels, ["phone", "hook"]);
  assert.equal(renamed.rules[0].steps[1].channel, "phone");

  const dropped = renameChannel(cfg, "bark", null);
  assert.deepEqual(dropped.notify.channels, []);
  assert.deepEqual(dropped.rules[0].alerts.channels, ["hook"]);
  assert.equal(dropped.rules[0].steps[1].channel, "bark", "the save names the step that lost its channel");

  assert.equal(channelNames(cfg, ["bark", "gone"]), "bark · gone");
  assert.equal(channelNames(cfg, []), "");
});

test("restartedRules predicts which saved sessions a save restarts", () => {
  const before = sampleConfig();
  before.rules[0].retry_interval = 1;
  before.rules.push({ ...before.rules[0], id: "off", enabled: false, local_port: 41001 });
  const ids = (after) => restartedRules(before, after, "ppp0").map((r) => r.id);
  const withRule = (i, patch) => ({ ...before, rules: before.rules.map((r, j) => (j === i ? { ...r, ...patch } : r)) });

  assert.deepEqual(ids(before), [], "nothing changed");
  assert.deepEqual(ids(withRule(0, { note: "x", steps: [] })), [], "notes and steps keep the session");
  assert.deepEqual(ids(withRule(0, { local_port: 41005 })), ["qb"]);
  assert.deepEqual(ids(withRule(0, { interface: "ppp0" })), [], "the WAN it already uses");
  assert.deepEqual(ids(withRule(0, { retry_interval: 0 })), [], "0 and 1 s are the same");
  assert.deepEqual(ids(withRule(0, { retry_interval: 20 })), ["qb"]);
  assert.deepEqual(ids(withRule(0, { enabled: false })), [], "a stopped session restarts nothing");
  assert.deepEqual(ids(withRule(1, { enabled: true })), ["off"], "enabling starts a saved rule");
  assert.deepEqual(ids({ ...before, general: { ...before.general, validate: false } }), ["qb"]);
  assert.deepEqual(ids({ ...before, general: { ...before.general, stun_servers: ["stun.example.org:3478"] } }), ["qb"]);
  const own = withRule(0, { stun_servers: ["stun.example.net:3478"] });
  assert.deepEqual(ids(own), [], "its own list, equal to the shared one");
  assert.deepEqual(ids({ ...before, rules: [...before.rules, { ...before.rules[0], id: "new" }] }), [], "new rules");
  // Clearing a manual WAN falls back to the detected one, not the old override.
  const manual = { ...before, general: { ...before.general, wan_interface: "eth9" } };
  const cleared = { ...manual, general: { ...manual.general, wan_interface: "" } };
  assert.deepEqual(restartedRules(manual, cleared, "ppp0").map((r) => r.id), ["qb"]);
  assert.deepEqual(restartedRules({ ...manual, general: { ...manual.general, wan_interface: "ppp0" } }, cleared, "ppp0"), []);
});

test("annotate and stripMeta round-trip the saved shape", () => {
  const cfg = sampleConfig();
  const annotated = annotate(cfg);
  assert.equal(annotated.rules[0].$orig, "qb");
  assert.equal(annotated.channels[1].headers[0].$orig, "Authorization");
  assert.deepEqual(stripMeta(annotated), cfg);
  assert.equal(differs(annotated, cfg), false);
  // Keys come from IDs, so a reload keeps rows (and their open state) in place.
  const again = annotate(cfg);
  assert.equal(again.rules[0].$key, annotated.rules[0].$key);
  assert.equal(again.rules[0].steps[0].$key, "rule:qb/step:gist");
  assert.equal(again.channels[1].headers[1].$key, annotated.channels[1].headers[1].$key);
  // An editor adopting a reloaded copy keeps its own keys.
  const draft = [{ ...annotated.apps[0], $key: "k1" }];
  assert.equal(carryKeys(again.apps, draft)[0].$key, "k1");
  assert.equal(carryKeys(again.apps, draft)[1].$key, "app:plex");
});

test("freshList names every entity that must not inherit a secret", () => {
  const saved = annotate(sampleConfig());
  assert.deepEqual(freshList(saved, saved), []);
  const next = structuredClone(saved);
  next.channels[0] = { ...next.channels[0], id: "phone" }; // renamed
  next.apps = next.apps.filter((a) => a.id !== "plex");
  next.apps.push({ ...saved.apps[0], id: "plex", $orig: undefined }); // a new connection reusing a deleted ID
  next.rules[0].steps.push({ ...newStep("http", "sync", []), id: "hook" }); // new step
  assert.deepEqual(freshList(saved, next), ["apps/plex", "channels/phone", "rules/qb/steps/hook"]);
  // A changed type at the same path is fresh too.
  const typed = structuredClone(saved);
  typed.channels[1] = { ...saved.channels[0], id: "hook", $orig: "hook" };
  assert.deepEqual(freshList(saved, typed), ["channels/hook"]);
  // A renamed rule covers its steps.
  const rule = structuredClone(saved);
  rule.rules[0] = { ...rule.rules[0], id: "qb2" };
  assert.deepEqual(freshList(saved, rule), ["rules/qb2"]);
});

test("hasInvalidNumber finds a number field holding bad text", () => {
  assert.equal(hasInvalidNumber(sampleConfig()), false);
  const cfg = sampleConfig();
  cfg.rules[0].local_port = Number.NaN;
  assert.equal(hasInvalidNumber(cfg), true);
});

test("channel references cover explicit, inherited and alert uses", () => {
  const cfg = sampleConfig();
  cfg.rules[0].steps.push({ ...newStep("notify", "notify", []), id: "n1", channel: "" });
  cfg.rules[0].steps.push({ ...newStep("notify", "notify", []), id: "n2", channel: "hook", enabled: false });
  cfg.rules.push({ ...cfg.rules[0], id: "r2", name: "", alerts: { mode: "global", channels: [] }, steps: [] });
  const kinds = (id) => channelRefs(cfg, id).map((r) => `${r.rule}/${r.step ?? "-"}:${r.kind}:${r.state}`);
  assert.deepEqual(kinds("bark"), ["qb/n1:inherited:enabled", "qb/-:alerts:enabled", "r2/-:alertsDefault:enabled"]);
  assert.deepEqual(kinds("hook"), ["qb/n2:explicit:disabled", "qb/-:alerts:enabled"]);
  // Deleting the last default leaves the inherited step and default alerts without a
  // channel; custom alerts that name it block too, however many channels they list.
  assert.deepEqual(channelImpact(cfg, "bark", true).blocking.map((r) => r.kind), ["inherited", "alerts", "alertsDefault"]);
  assert.deepEqual(channelImpact(cfg, "hook", true).blocking.map((r) => r.kind), ["explicit", "alerts"]);
  assert.deepEqual(channelImpact(cfg, "hook", false).blocking, []);
  // Removing the last default (without deleting the channel) strands only inherited steps.
  assert.deepEqual(channelImpact(cfg, "bark", false).blocking.map((r) => r.kind), ["inherited"]);
  cfg.rules[0].steps.push({ ...newStep("app", "sync", [], "qb"), id: "sync" });
  assert.deepEqual(appRefs(cfg, "qb").map((r) => `${r.rule}/${r.step}`), ["qb/sync"]);
});

test("receiverChanges lists the notify steps and alerts that reach fewer channels", () => {
  const before = sampleConfig();
  before.notify.channels = ["bark", "hook"];
  before.rules[0].alerts = { mode: "global", channels: [] };
  before.rules[0].steps.push({ ...newStep("notify", "notify", []), id: "n1", channel: "" });
  before.rules[0].steps.push({ ...newStep("notify", "notify", []), id: "n2", channel: "hook" });
  const narrowed = structuredClone(before);
  narrowed.notify.channels = ["bark"];
  const changes = (after) => receiverChanges(before, after).map((c) => `${c.step ?? "alerts"}:-${c.lost.join(",")}:${c.left.join(",") || "none"}`);
  assert.deepEqual(changes(narrowed), ["alerts:-hook:bark", "n1:-hook:bark"]);
  // No defaults left: the inherited step and the default alerts reach nothing.
  const none = structuredClone(before);
  none.notify.channels = [];
  assert.deepEqual(changes(none), ["alerts:-bark,hook:none", "n1:-bark,hook:none"]);
  // A new rule or step has nothing to lose.
  const added = structuredClone(none);
  added.rules[0].steps.push({ ...newStep("notify", "notify", []), id: "n3", channel: "" });
  assert.equal(changes(added).length, 2);
  assert.deepEqual(changes(structuredClone(before)), []);
});

test("dnatForApp takes the app's mode and LAN host", () => {
  const cfg = sampleConfig();
  const keep = { mode: "none", host: "192.168.77.99", port: 0 };
  // Listening apps follow the public port on their own host.
  assert.deepEqual(dnatForApp(cfg.apps[0], keep), { mode: "follow", host: "192.168.77.10", port: 0 });
  // Plex publishes a fixed port: the one in its URL.
  assert.deepEqual(dnatForApp(cfg.apps[1], keep), { mode: "fixed", host: "192.168.77.20", port: 32400 });
  // A host name is no DNAT target: the rule's host stays.
  assert.deepEqual(dnatForApp(cfg.apps[2], keep), { mode: "follow", host: "192.168.77.99", port: 0 });
});

test("secret paths follow ui-rpc §4 and detect renames", () => {
  const cfg = annotate(sampleConfig());
  const saved = new Set(["channels/bark/key", "channels/hook/headers/Authorization", "rules/qb/steps/gist/token"]);
  const none = new Set();

  const bark = channelSecrets(cfg.channels[0]);
  assert.deepEqual(bark.map((r) => r.path), ["channels/bark/key"]);
  assert.equal(secretState(bark[0], saved, none), "saved");
  assert.equal(secretState(bark[0], saved, new Set(["channels/bark/key"])), "cleared");

  const hook = channelSecrets(cfg.channels[1]);
  assert.deepEqual(hook.map((r) => [r.field, r.path]), [
    ["url", "channels/hook/url"],
    ["headers.0.value", "channels/hook/headers/Authorization"],
  ]);
  assert.equal(secretState(hook[0], saved, none), "empty");

  const renamed = { ...cfg.rules[0], id: "qbit" };
  const gist = stepSecrets(renamed, renamed.steps[0]);
  assert.equal(gist[0].path, "rules/qbit/steps/gist/token");
  assert.equal(gist[0].origPath, "rules/qb/steps/gist/token");
  assert.equal(secretState(gist[0], saved, none), "moved");
  assert.deepEqual(gist.map((r) => [r.field, r.path]), [
    ["token", "rules/qbit/steps/gist/token"],
    ["secret", "rules/qbit/steps/gist/secret"],
  ]);
  assert.equal(secretState(gist[1], saved, none), "empty");

  const header = { ...cfg.channels[1], headers: [{ ...cfg.channels[1].headers[0], name: "X-Token" }] };
  assert.equal(secretState(channelSecrets(header)[1], saved, none), "moved");

  const fresh = { ...cfg.channels[0], $orig: undefined };
  assert.equal(secretState(channelSecrets(fresh)[0], saved, none), "empty");

  assert.deepEqual(clearList(new Set(["channels/bark/key", "channels/gone/key"]), saved), ["channels/bark/key"]);

  const [qbKey, qbPass] = appSecrets(cfg.apps[0]);
  assert.deepEqual([qbKey.field, qbKey.path], ["api_key", "apps/qb/api_key"]);
  assert.deepEqual([qbPass.field, qbPass.path], ["password", "apps/qb/password"]);
  assert.equal(secretState(qbPass, new Set(["apps/qb/password"]), none), "saved");
  assert.equal(secretState(appSecrets({ ...cfg.apps[0], id: "qb2" })[1], new Set(["apps/qb/password"]), none), "moved");
  assert.deepEqual(appSecrets(cfg.apps[1]).map((r) => r.path), ["apps/plex/token", "apps/plex/device_key"]);
});

test("a connection's sign-in comes from what it stores and saving one drops the others", () => {
  const [qb, plex, ds] = annotate(sampleConfig()).apps;
  const none = new Set();
  // New connections start with the recommended method.
  assert.equal(appAuth({ ...qb, $orig: undefined }, none), "api_key");
  assert.equal(appAuth({ ...plex, $orig: undefined }, none), "plex_tv");
  // Saved ones: a stored key wins, then a user name or token, then no sign-in.
  assert.equal(appAuth(qb, new Set(["apps/qb/api_key"])), "api_key");
  assert.equal(appAuth(qb, none), "login");
  assert.equal(appAuth({ ...qb, username: "" }, none), "whitelist");
  assert.equal(appAuth(plex, new Set(["apps/plex/device_key"])), "plex_tv");
  assert.equal(appAuth(plex, new Set(["apps/plex/token"])), "token");
  assert.equal(appAuth({ ...plex, token: "typed" }, none), "token");
  assert.equal(appAuth(plex, none), "network");
  assert.equal(appAuth(ds, none), "login");

  const [keyed, dropQb] = withAuth({ ...qb, api_key: "qbt_x", password: "pw" }, "api_key", none);
  assert.deepEqual([keyed.api_key, keyed.username, keyed.password], ["qbt_x", "", ""]);
  assert.deepEqual([...dropQb].sort(), ["apps/qb/password"]);
  const [login, dropLogin] = withAuth(qb, "login", new Set(["apps/qb/password"]));
  assert.equal(login.username, "admin");
  assert.deepEqual([...dropLogin].sort(), ["apps/qb/api_key", "apps/qb/password"]);
  const [network, dropPlex] = withAuth({ ...plex, token: "t" }, "network", none);
  assert.deepEqual([network.token, network.device_key], ["", ""]);
  assert.deepEqual([...dropPlex].sort(), ["apps/plex/device_key", "apps/plex/token"]);
  // A manual token stays until plex.tv links the device: a failed link leaves a working connection.
  assert.deepEqual([...withAuth(plex, "plex_tv", none)[1]], []);
  assert.deepEqual([...withAuth(ds, "login", none)[1]], []);
});

test("a rule created from a connection is prefilled by app type", () => {
  const cfg = annotate(sampleConfig());
  assert.deepEqual(urlHostPort("http://192.168.77.10:8080"), { host: "192.168.77.10", port: 8080 });
  assert.deepEqual(urlHostPort("https://nas.example.com"), { host: "nas.example.com", port: 443 });
  assert.equal(urlHostPort("ftp://x"), null);
  assert.equal(isLanIpv4("192.168.77.10"), true);
  assert.equal(isLanIpv4("203.0.113.5"), false);

  const qb = ruleFromApp(cfg, cfg.apps[0]);
  assert.equal(qb.name, "qBittorrent");
  assert.equal(qb.id, "qbittorrent");
  assert.equal(qb.proto, "tcp");
  assert.deepEqual(qb.dnat, { mode: "follow", host: "192.168.77.10", port: 0 });
  assert.deepEqual(qb.steps.map((s) => [s.type, s.stage]), [["app", "sync"], ["notify", "notify"]]);
  assert.equal(qb.steps[0].id, "sync");
  assert.equal(qb.steps[0].app, "qb");
  assert.equal(qb.steps[0].stop_on_failure, true);

  const plex = ruleFromApp(cfg, cfg.apps[1]);
  assert.deepEqual(plex.dnat, { mode: "fixed", host: "192.168.77.20", port: 32400 });
  assert.deepEqual([plex.steps[0].id, plex.steps[0].stage, plex.steps[0].stop_on_failure], ["publish", "publish", false]);
  // A host name is not a DNAT target.
  assert.deepEqual(ruleFromApp(cfg, cfg.apps[2]).dnat, { mode: "follow", host: "", port: 0 });
});

test("issue helpers split paths by editor and field", () => {
  const issues = [
    { path: "rules.0.local_port", code: "invalid_port" },
    { path: "rules.0.stun_servers.2", code: "invalid_server" },
    { path: "rules.0.stun_servers", code: "too_many" },
    { path: "rules.0.steps.1.url", code: "invalid_url" },
    { path: "rules.1.id", code: "duplicate_id" },
    { path: "rules.10.id", code: "invalid_id" },
  ];
  const map = issuesUnder(issues, "rules.0");
  assert.deepEqual(map.get("local_port"), ["invalid_port"]);
  assert.deepEqual(map.get("steps.1.url"), ["invalid_url"]);
  assert.equal(map.has("id"), false);
  assert.deepEqual(fieldIssues(map, "stun_servers"), [[2, "invalid_server"], [null, "too_many"]]);
  assert.deepEqual(issuesUnder(issues, "rules.1").get("id"), ["duplicate_id"]);
  assert.deepEqual(
    unclaimed(issues, (p) => p.startsWith("rules.0.")).map((i) => i.path),
    ["rules.1.id", "rules.10.id"],
  );
  assert.deepEqual(lines(" a \n\n b\n"), ["a", "b"]);
});

test("headerState and splitAddr", () => {
  assert.equal(headerState(true, true, null), "running");
  assert.equal(headerState(false, false, null), "disabled");
  assert.equal(headerState(true, false, null), "error");
  assert.equal(headerState(null, null, null), "unknown");
  assert.deepEqual(splitAddr("203.0.113.5:41001"), { ip: "203.0.113.5", port: "41001" });
});

// ---- status and run summary -------------------------------------------------

const ADDR = "203.0.113.5:41001";
const stepResult = (patch) => ({ id: "s", name: "", type: "http", stage: "sync", status: "ok", message: "", attempts: 1, ms: 5, ...patch });
const eventOf = (patch) => ({ seq: 1, rev: 0, time: 10, kind: "mapped", addr: ADDR, old: null, ok: true, steps: [], finished: 11, notice: "", ...patch });
const ruleStatus = (patch) => ({
  id: "qb", enabled: true, phase: "mapped", mapped: ADDR, current: ADDR, since: 1, error: "", dnat: null, target_ok: null,
  history: [ADDR], busy: false, last_event: null, ...patch,
});
const statusOf = (rules, patch) => ({
  version: "0", commit: "", pid: 1, started: 1, now: 2, clock: true, wan: "ppp0",
  fw: { ok: true, message: "", checked: 1, forwards: 0, forward_dnat: true }, rules, ...patch,
});

test("runSummary reads mapping, linkage and notices from the event alone", () => {
  const dnat = stepResult({ id: "dnat", type: "dnat", stage: "dnat", status: "skipped", reason: "not_required" });
  const ok = eventOf({ steps: [stepResult({}), dnat] });
  const sum = runSummary({ running: true }, ruleStatus({ last_event: ok }), ok);
  assert.deepEqual([sum.mapping.code, sum.linkage.code, sum.notice, sum.severity], ["mapped", "ok", null, "ok"]);

  const failed = eventOf({ ok: false, steps: [stepResult({ status: "failed", class: "offline" }), stepResult({ id: "b", status: "failed" }), dnat] });
  const bad = runSummary({ running: true }, ruleStatus({}), failed).linkage;
  assert.deepEqual([bad.code, bad.first.id, bad.more, bad.severity], ["failed", "s", 1, "error"]);
  // A failure for an address the session no longer holds is history, not an alarm.
  const stale = runSummary({ running: true }, ruleStatus({ current: "203.0.113.5:41002" }), failed);
  assert.deepEqual([stale.linkage.code, stale.severity], ["staleFailed", "ok"]);
  // Disabled rules and a stopped service raise nothing.
  assert.equal(runSummary({ running: true }, ruleStatus({ enabled: false }), failed).severity, "neutral");
  assert.equal(runSummary({ running: false }, ruleStatus({}), failed).severity, "neutral");

  const review = eventOf({ steps: [stepResult({ status: "skipped", reason: "review" })] });
  assert.equal(runSummary({ running: true }, ruleStatus({}), review).linkage.code, "review");
  assert.equal(runSummary({ running: true }, ruleStatus({ busy: true }), ok).linkage.code, "running");
  assert.equal(runSummary({ running: true }, ruleStatus({ trigger: "blocked:persist" }), ok).linkage.code, "blocked");
  assert.equal(runSummary({ running: true }, ruleStatus({ phase: "failing", down_since: 5 }), ok).mapping.code, "down");

  const delivery = (state) => ({ kind: "failure", state, merged: [], channels: [] });
  const notice = (list, steps = []) => runSummary({ running: true }, ruleStatus({}), eventOf({ steps, notice_delivery: list })).notice;
  assert.equal(notice([delivery("queued"), delivery("delivered")]).code, "queued");
  // A failure stays visible while another notice is still queued.
  assert.deepEqual([notice([delivery("queued"), delivery("failed")]).code, notice([delivery("queued"), delivery("failed")]).severity], ["partial", "warn"]);
  // A notify step waiting for review is a warning, not silence.
  const pending = stepResult({ id: "n", type: "notify", stage: "notify", status: "skipped", reason: "review" });
  assert.deepEqual([notice([], [pending]).code, notice([], [pending]).severity], ["review", "warn"]);
  assert.equal(notice([delivery("failed")]).code, "failed");
  assert.equal(notice([delivery("failed"), delivery("merged")]).code, "partial");
  assert.equal(notice([delivery("skipped")]).code, "skipped");
  assert.equal(notice([], [stepResult({ type: "notify", stage: "notify" })]).code, "delivered");
  assert.equal(runSummary({ running: true }, null, eventOf({ notice: "已通知" })).notice.code, "legacy");
});

test("statusWarnings and shownAddress", () => {
  const failed = eventOf({ ok: false, steps: [stepResult({ status: "failed" })] });
  assert.deepEqual(statusWarnings(statusOf([ruleStatus({ last_event: failed })])), ["linkage:qb"]);
  assert.deepEqual(statusWarnings(statusOf([ruleStatus({ enabled: false, phase: "failing", last_event: failed })])), []);
  assert.deepEqual(statusWarnings(statusOf([], { persist: { ok: false, message: "x", degraded: "" } })), ["persist"]);
  assert.deepEqual(statusWarnings(statusOf([], { persist: { ok: true, message: "", degraded: "bad" } })), ["degraded"]);
  assert.deepEqual(shownAddress(ruleStatus({})), { addr: ADDR, current: true });
  assert.deepEqual(shownAddress(ruleStatus({ phase: "failing", current: null, last_mapped: ADDR })), { addr: ADDR, current: false });
  assert.equal(shownAddress(ruleStatus({ current: null, mapped: null, history: [] })), null);
});

test("status snapshots: shape, order and event keys", () => {
  assert.equal(isStatus(statusOf([ruleStatus({})])), true);
  assert.equal(isStatus({ now: 1 }), false);
  assert.equal(isStatus(statusOf([{ id: 1 }])), false);
  const a = statusOf([], { boot_id: "x", snapshot_seq: 5, started: 100 });
  assert.equal(newerSnapshot(null, a, "x"), true);
  assert.equal(newerSnapshot(null, a, null), false, "no daemon start confirmed yet");
  assert.equal(newerSnapshot(a, { ...a, snapshot_seq: 4 }, "x"), false, "an older snapshot of the same daemon");
  assert.equal(newerSnapshot(a, { ...a, snapshot_seq: 6 }, "x"), true);
  // Only the start the status call confirmed counts, whatever `started` says.
  const restart = { ...a, boot_id: "y", snapshot_seq: 1 };
  assert.equal(newerSnapshot(a, restart, "y"), true, "a restart in the same second");
  assert.equal(newerSnapshot(a, { ...restart, started: 40 }, "y"), true, "a restart after the clock went back");
  assert.equal(newerSnapshot(restart, { ...a, snapshot_seq: 9, started: 200 }, "y"), false, "a late file of the old daemon");
  assert.equal(newerSnapshot(a, restart, "x"), false, "a start the status call did not confirm");
  assert.notEqual(eventKey(eventOf({})), eventKey(eventOf({ rev: 1 })), "a receipt revision is an update");
  assert.equal(eventKey(null), "");
});

test("only the newest config load counts", () => {
  const gate = loadGate();
  // A is delayed, B starts and fails, then A arrives.
  const a = gate.begin();
  const b = gate.begin();
  assert.equal(gate.current(b), true, "B reports its failure");
  assert.equal(gate.current(a), false, "A is stale: it can neither show its copy nor lift the write lock");
  // A write makes every load before it stale, the newest too.
  const c = gate.begin();
  gate.write();
  assert.equal(gate.current(c), false);
  assert.equal(gate.current(gate.begin()), true);
});

test("run history: newest event and older runs by seq", () => {
  const ev = (seq, rev = 0, patch = {}) => eventOf({ seq, rev, ...patch });
  assert.equal(newerEvent(ev(3), ev(4)).seq, 4);
  assert.equal(newerEvent(ev(4, 1), ev(4)).rev, 1, "a receipt update of the same run");
  assert.equal(newerEvent(ev(4), ev(4, 2)).rev, 2);
  assert.equal(newerEvent(null, ev(2)).seq, 2);
  const legacy = eventOf({ seq: undefined, rev: undefined, time: 9 });
  assert.equal(newerEvent(legacy, ev(5)), legacy, "without seqs the status wins");
  // The latest run is left out wherever it sits; legacy rows only at the head.
  assert.deepEqual(olderEvents([ev(5), ev(4), ev(3)], ev(4)).map((e) => e.seq), [5, 3]);
  assert.deepEqual(olderEvents([ev(5), ev(4)], null).map((e) => e.seq), [5, 4]);
  const head = eventOf({ seq: undefined, time: 9, finished: 10 });
  const same = eventOf({ seq: undefined, time: 9, finished: 10 });
  assert.equal(olderEvents([head, same], head).length, 1);
});

// ---- Round 3 contracts ---------------------------------------------------------

test("endpoint names one server per host and port, as net.rs does", () => {
  for (const s of ["stun.example.com", "STUN.example.com.:3478", "stun.example.com:03478", " stun.example.com "]) {
    assert.equal(endpoint(s, STUN_PORT), "stun.example.com:3478", s);
  }
  assert.equal(endpoint("www.example.com", KEEPALIVE_PORT), "www.example.com:80");
  assert.equal(endpoint("www.example.com:80", KEEPALIVE_PORT), "www.example.com:80");
  assert.notEqual(endpoint("www.example.com:3478", KEEPALIVE_PORT), endpoint("www.example.com", KEEPALIVE_PORT));
  assert.notEqual(endpoint("stun.example.com:19302", STUN_PORT), endpoint("stun.example.com", STUN_PORT));
  for (const bad of ["", ":3478", "host:", "host:0", "host:65536", "host:x", "[::1]:3478", "a:b:3478", "."]) {
    assert.equal(endpoint(bad, STUN_PORT), null, bad);
  }
  assert.deepEqual(splitHostPort("stun.example.com:19302", STUN_PORT), ["stun.example.com", 19302]);
  assert.deepEqual(splitHostPort("stun.example.com", STUN_PORT), ["stun.example.com", 3478]);
});

test("the preview refuses duplicate endpoints with each list's default port", () => {
  const cfg = sampleConfig();
  cfg.general.stun_servers = ["stun.example.com", "STUN.example.com.:3478", "stun.example.com:19302"];
  cfg.general.keepalive_hosts = ["www.example.com", "www.example.com:80", "www.example.com:3478"];
  cfg.rules[0].keepalive_hosts = ["www.example.org:80", "WWW.EXAMPLE.ORG", "bad host"];
  const issues = previewValidate(cfg).filter((i) => /servers|hosts/.test(i.path));
  assert.deepEqual(issues, [
    { path: "general.stun_servers.1", code: "duplicate_server" },
    { path: "general.keepalive_hosts.1", code: "duplicate_server" },
    { path: "rules.0.keepalive_hosts.1", code: "duplicate_server" },
    { path: "rules.0.keepalive_hosts.2", code: "invalid_server" },
  ]);
});

/** Sets a value at a dotted path; an index one past the end appends. */
function setAt(root, path, value) {
  const keys = path.split(".");
  const last = keys.pop();
  const parent = keys.reduce((o, k) => o[k], root);
  if (Array.isArray(parent) && Number(last) === parent.length) parent.push(value);
  else parent[last] = value;
}

test("preview secret binding matches the shared vector (config.rs shared_secret_binding_vector)", () => {
  const vector = JSON.parse(readFileSync(new URL("../../tests/vectors/secret-binding.json", import.meta.url), "utf8"));
  assert.ok(vector.cases.length >= 20);
  for (const c of vector.cases) {
    const page = forUi(vector.base);
    for (const [path, value] of c.set ?? []) setAt(page, path, structuredClone(value));
    const issues = mergeSecrets(page, vector.base, { clear: c.clear ?? [], fresh: c.fresh ?? [], keep: c.keep ?? [], renamed: c.renamed ?? [] })
      .map((i) => [i.path, i.code])
      .sort((a, b) => (a.join() < b.join() ? -1 : 1));
    assert.deepEqual(issues, c.issues, c.name);
    const values = new Map(secretSlots(page).map(([path, obj, key]) => [path, obj[key]]));
    assert.deepEqual([...values].filter(([, v]) => v === "").map(([p]) => p).sort(), c.empty, c.name);
    for (const [path, want] of Object.entries(c.values ?? {})) assert.equal(values.get(path), want, `${c.name}: ${path}`);
    if (c.script !== undefined) assert.equal(page.rules[0].steps.find((a) => a.type === "script").script, c.script, c.name);
  }
});

test("headerRows says which secret header rows keep, and which are new", () => {
  const saved = new Set(["channels/hook/headers/Authorization", "rules/qb/steps/h/headers/Cookie", "rules/qb/steps/h/headers/X-Key"]);
  const base = sampleConfig();
  base.rules[0].steps.push({
    id: "h", name: "", type: "http", enabled: true, stage: "sync", stop_on_failure: false, retries: 2, timeout: 20, review: false,
    method: "POST", url: "http://192.168.77.10:8080/api", body: "", expect: "",
    headers: [{ name: "Cookie", value: "", secret: true }, { name: "X-Key", value: "", secret: true }],
  });
  const loaded = annotate(base);
  const all = ["channels/hook/headers/Authorization", "rules/qb/steps/h/headers/Cookie", "rules/qb/steps/h/headers/X-Key"];
  assert.deepEqual(headerRows(loaded, saved, []), { keep: all, fresh: [], renamed: [] });
  // Reorder: the rows keep their names.
  const moved = structuredClone(loaded);
  moved.rules[0].steps[1].headers.reverse();
  assert.deepEqual(headerRows(moved, saved, []), { keep: all, fresh: [], renamed: [] });
  // Deleted and made again under the same name (HTTP step and Webhook channel).
  for (const [owner, rows, path] of [
    [(c) => c.rules[0].steps[1], 0, "rules/qb/steps/h/headers/Cookie"],
    [(c) => c.channels[1], 0, "channels/hook/headers/Authorization"],
  ]) {
    const again = structuredClone(loaded);
    const row = owner(again).headers.splice(rows, 1)[0];
    owner(again).headers.push({ name: row.name, value: "", secret: true });
    assert.deepEqual(headerRows(again, saved, []), { keep: all.filter((p) => p !== path), fresh: [path], renamed: [] }, path);
  }
  for (const pick of [(c) => c.rules[0].steps[1], (c) => c.channels[1]]) {
    for (const move of ["remove", "insert", "reorder"]) {
      const cfg = structuredClone(loaded);
      const headers = pick(cfg).headers;
      const original = headers[0];
      headers.unshift({ name: "a", secret: false, value: "a" });
      if (move === "remove") headers.shift();
      if (move === "reorder") headers.reverse();
      original.name = "Renamed";
      const intent = headerRows(cfg, saved, []);
      assert.equal(intent.renamed.length, 1);
      assert.match(intent.renamed[0], /headers\/Renamed$/);
      assert.deepEqual(headerRows(cfg, saved, intent.renamed).renamed, []);
      original.value = "new";
      assert.deepEqual(headerRows(cfg, saved, []).renamed, []);
    }
  }
  const renamed = structuredClone(loaded);
  renamed.channels[1].headers[0].name = "X-Auth";
  renamed.rules[0].steps[1].headers[0].name = "X-Session";
  assert.deepEqual(headerRows(renamed, saved, []), { keep: ["rules/qb/steps/h/headers/X-Key"], fresh: [], renamed: ["channels/hook/headers/X-Auth", "rules/qb/steps/h/headers/X-Session"] });
  // Cleared or typed again: not kept.
  const cleared = structuredClone(loaded);
  cleared.rules[0].steps[1].headers[1].value = "new";
  assert.deepEqual(headerRows(cleared, saved, ["rules/qb/steps/h/headers/Cookie"]).keep, ["channels/hook/headers/Authorization"]);
  // A renamed step or channel is fresh as a whole (freshList), so its rows keep nothing.
  const step = structuredClone(loaded);
  step.rules[0].steps[1].id = "h2";
  assert.deepEqual(headerRows(step, saved, []).keep, ["channels/hook/headers/Authorization"]);
});

test("a custom Webhook body without {{is_test}} is warned about before a test", () => {
  const hook = { ...sampleConfig().channels[1], body: '{"text":"{{addr}}"}' };
  assert.equal(unmarkedWebhook(hook), true);
  assert.equal(unmarkedWebhook({ ...hook, body: '{"test":{{ is_test }}}' }), false);
  assert.equal(unmarkedWebhook({ ...hook, body: "" }), false, "the built-in body marks tests");
  for (const body of ["   ", "\n\t"]) assert.equal(unmarkedWebhook({ ...hook, body }), false);
  assert.equal(unmarkedWebhook(sampleConfig().channels[0]), false);
});

test("a mixed notice keeps its badge and counts every kind", () => {
  const delivery = (state) => ({ kind: "failure", state, merged: [], channels: [] });
  const review = stepResult({ id: "n", type: "notify", stage: "notify", status: "skipped", reason: "review" });
  const notice = (list, steps = []) => runSummary({ running: true }, ruleStatus({}), eventOf({ steps, notice_delivery: list })).notice;
  const mixed = { delivered: 1, failed: 1, queued: 0, review: 0 };
  const group = { ...delivery("partial"), channels: [{ id: "a", state: "delivered" }, { id: "b", state: "failed" }] };
  const inline = { ...review, status: "failed", reason: "partial", params: { sent: ["a"], failed: [{ id: "b" }] } };
  for (const result of [notice([group]), notice([], [inline]), notice([{ ...delivery("merged"), merged: ["a"] }], [inline])]) {
    assert.deepEqual([result.code, result.counts], ["partial", mixed]);
  }
  assert.deepEqual(notice([], [{ ...inline, status: "pending", params: { sent: ["a"], pending: ["b"] } },review]).counts,
    { delivered: 1, failed: 0, queued: 1, review: 1 });
  assert.deepEqual(notice([group], [inline]).counts, { ...mixed, delivered: 2, failed: 2 });
  const fq = notice([delivery("failed"), delivery("queued")]);
  assert.deepEqual([fq.code, fq.counts], ["partial", { delivered: 0, failed: 1, queued: 1, review: 0 }]);
  const fd = notice([delivery("failed"), delivery("delivered")]);
  assert.deepEqual([fd.code, fd.counts], ["partial", { delivered: 1, failed: 1, queued: 0, review: 0 }]);
  const fqr = notice([delivery("failed"), delivery("queued")], [review]);
  assert.deepEqual([fqr.code, fqr.severity, fqr.counts], ["partial", "warn", { delivered: 0, failed: 1, queued: 1, review: 1 }]);
  // A notify step recorded before sending counts as queued.
  const sending = stepResult({ id: "n", type: "notify", stage: "notify", status: "pending", reason: "sending" });
  assert.deepEqual(notice([], [sending]).counts, { delivered: 0, failed: 0, queued: 1, review: 0 });
});

// ---- preview targets (the same contracts as rpc.rs) -------------------------------

function preview(options = {}) {
  const runs = [];
  const server = createPreviewServer({ asyncStepMs: 1, onRun: (target, input) => runs.push([target, input]), ...options });
  return { server, runs, call: server.call };
}
const HEADER = "rules/qb/steps/qb-port/headers/Cookie";

test("preview tests run only the config version the page confirmed", () => {
  const { server, runs, call } = preview();
  const v1 = call("load").config_version;
  for (const [target, arg, flag] of [["test_step", { rule: "qb", step: "qb-port" }, "tested"], ["test_channel", { channel: "bark" }, "sent"]]) {
    assert.deepEqual(call(target, arg), { [flag]: false, conflict: true, code: "version_required", config_version: v1 }, target);
    assert.deepEqual(call(target, { ...arg, config_version: "0-0000000000000000" }), { [flag]: false, conflict: true, code: "config_conflict", config_version: v1 });
    assert.equal(runs.length, 0, `${target}: nothing ran`);
  }
  assert.equal(call("test_step", { rule: "qb", step: "qb-port", config_version: v1 }).status, "ok");
  assert.deepEqual(call("test_channel", { channel: "bark", config_version: v1 }), { sent: true, message: "Bark 已接受" });
  assert.deepEqual(runs.map(([t]) => t), ["test_step", "test_channel"]);
  // Another save makes the confirmed version stale.
  const page = call("load");
  assert.equal(call("save", { config: page.config, keep: [HEADER], base_version: v1 }).saved, true);
  assert.equal(call("test_channel", { channel: "bark", config_version: v1 }).code, "config_conflict");
  assert.equal(runs.length, 2);
  server.emit("close");
});

test("preview save keeps a secret header only when the page says so", () => {
  const { server, call } = preview();
  const page = call("load");
  assert.deepEqual(page.secrets.filter((p) => p.includes("/headers/")), [HEADER]);
  const refused = call("save", { config: page.config, base_version: page.config_version });
  assert.deepEqual(refused.issues, [{ path: "rules.0.steps.0.headers.0.value", code: "secret_ambiguous" }]);
  const fresh = call("save", { config: page.config, fresh: [HEADER], base_version: page.config_version });
  assert.equal(fresh.saved, true);
  assert.deepEqual(call("load").secrets.filter((p) => p.includes("/headers/")), [], "a fresh row starts empty");
  server.emit("close");
});

test("preview keeps every script off load; inspect_step reads it on request", () => {
  const { server, call } = preview();
  call("import_lucky", { json: "{}", include_scripts: true });
  const path = "rules/lucky-nas/steps/lucky-script/script";
  const read = () => call("inspect_step", { rule: "lucky-nas", step: "lucky-script" });
  let page = call("load");
  assert.doesNotMatch(JSON.stringify(page), /preview-hook-token/);
  assert.deepEqual(page.scripts.filter((x) => x.path === path).map((x) => [x.size > 0, x.review]), [[true, true]]);
  assert.deepEqual(page.redacted, [path]);
  assert.match(read().script, /preview-hook-token/);
  // Approved: the text stays off load, still readable, and kept by a blank save.
  const step = page.config.rules.find((r) => r.id === "lucky-nas").steps[0];
  Object.assign(step, { review: false, enabled: true });
  assert.equal(call("save", { config: page.config, keep: [HEADER], base_version: page.config_version }).saved, true);
  page = call("load");
  assert.doesNotMatch(JSON.stringify(page), /preview-hook-token/);
  assert.deepEqual(page.scripts.filter((x) => x.path === path).map((x) => x.review), [false]);
  assert.deepEqual(page.redacted, [path]);
  assert.match(read().script, /preview-hook-token/);
  // An unrelated save keeps it too.
  page.config.rules[0].note = "unrelated";
  assert.equal(call("save", { config: page.config, keep: [HEADER], base_version: page.config_version }).saved, true);
  assert.match(read().script, /preview-hook-token/);
  // inspect_step masks the stored secrets a script repeats.
  const withSecret = call("load");
  withSecret.config.rules.find((r) => r.id === "lucky-nas").steps[0].script = "curl -H 'Authorization: Bearer preview-gist-token' https://example.com\n";
  assert.equal(call("save", { config: withSecret.config, keep: [HEADER], base_version: withSecret.config_version }).saved, true);
  assert.equal(read().script, "curl -H 'Authorization: Bearer ***' https://example.com\n");
  server.emit("close");
});

test("preview fixtures: a possible match warns, a shadowing rule fails the follow forward", () => {
  const warn = preview({ warning: true });
  const fw = warn.call("status").status.fw;
  assert.equal(fw.ok, true);
  assert.equal(fw.forwards, 2);
  assert.match(fw.warnings[0], /^PREROUTING 前面的规则可能先处理 ppp0 的流量：-A PREROUTING -s 10\.0\.0\.0\/8 /);
  warn.server.emit("close");

  const shadow = preview({ shadowed: true });
  const st = shadow.call("status").status;
  assert.equal(st.fw.ok, false);
  assert.match(st.fw.message, /^转发被拦截：PREROUTING 前面的规则拦下了 ppp0 tcp \d+ 的流量：/);
  assert.equal(st.fw.forwards, 1);
  assert.match(st.fw.message, /ppp0 tcp 41001 .*--dport 41001 -j RETURN$/);
  const ev = st.rules.find((r) => r.id === "qb").last_event;
  assert.notEqual(ev.addr.split(":")[1], "41001");
  const dnat = ev.steps.find((s) => s.type === "dnat");
  assert.equal(dnat.message, st.fw.message);
  assert.deepEqual([ev.ok, dnat.status, dnat.reason], [false, "failed", "shadowed"]);
  assert.deepEqual(ev.steps.filter((s) => s.type === "notify").map((s) => s.reason), ["prior_failed"]);
  // The fixed rule is not touched by the shadowing rule.
  assert.equal(st.rules.find((r) => r.id === "plex").last_event.steps.find((s) => s.type === "dnat").status, "ok");
  shadow.server.emit("close");
});

test("script inspection masks short secrets longest first in UTF-8", () => {
  const cfg = sampleConfig();
  cfg.channels[1].headers = ["abc", "abcXYZ", "字", "!", "é"].map((value, i) => ({ secret: true, name: `X-${i}`, value }));
  assert.equal(scrub("abcXYZ abc 字 ! é", cfg), "*** *** *** *** ***");
});
