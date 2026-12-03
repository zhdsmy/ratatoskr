import assert from "node:assert/strict";
import { test } from "node:test";
import {
  RpcError,
  createClient,
  newRid,
  postMeansLogin,
  readEnvelope,
  rpcParam,
} from "../src/core/rpc.ts";
import { REPLAY_HOLD_MS, REPLAY_LEAD_MS, canReplay, replayCursor, replayDurations } from "../src/core/flow.ts";
import {
  annotate,
  appAuth,
  appSecrets,
  isLanIpv4,
  ruleFromApp,
  urlHostPort,
  channelNames,
  channelSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  lines,
  moveStep,
  newRule,
  newStep,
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
import { headerState, splitAddr } from "../src/core/format.ts";

// ---- rpc -------------------------------------------------------------------

test("postMeansLogin detects the login page and -403", () => {
  assert.equal(postMeansLogin("<!doctype html><title>Login</title>"), true);
  assert.equal(postMeansLogin('{"result": -403}'), true);
  assert.equal(postMeansLogin('{"result": "-403"}'), true);
  assert.equal(postMeansLogin('{"result": 17}'), false);
  assert.equal(postMeansLogin("not json"), false);
});

test("rpcParam and newRid follow the bridge format", () => {
  const rid = newRid(() => 0.5);
  assert.match(rid, /^[a-z0-9]{12}$/);
  assert.equal(rpcParam(rid, "load", false, "zh-CN"), `rpc:${rid}:load:s:zh`);
  assert.equal(rpcParam(rid, "doctor", true, "en"), `rpc:${rid}:doctor:a:en`);
});

test("readEnvelope waits, returns data, and maps errors", () => {
  assert.deepEqual(readEnvelope({ v: 1, rid: "a", state: "running" }, "a"), { state: "wait" });
  assert.deepEqual(readEnvelope({ v: 1, rid: "b", state: "done", data: 1 }, "a"), { state: "wait" });
  assert.deepEqual(readEnvelope({ v: 1, rid: "a", state: "done", data: { x: 1 } }, "a"), { state: "done", data: { x: 1 } });
  assert.deepEqual(readEnvelope({ v: 1, rid: "a", state: "done" }, "a"), { state: "done", data: null });
  assert.throws(
    () => readEnvelope({ rid: "a", state: "error", error: { message: "守护进程未运行" } }, "a"),
    (e) => e instanceof RpcError && e.code === "backend" && e.message === "守护进程未运行",
  );
  assert.throws(
    () => readEnvelope({ rid: "a", state: "error", error: { code: "bridge_crashed" } }, "a"),
    (e) => e instanceof RpcError && e.code === "bridge_crashed",
  );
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
      if (n === 2) return { kind: "json", value: { v: 1, rid, state: "running" } };
      return { kind: "json", value: { v: 1, rid, state: "done", data: { ok: true } } };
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
      if (n === 1) return { kind: "json", value: { v: 1, rid, state: "running" } };
      if (n < 4) return { kind: "json", value: { v: 1, rid, state: "running", data: { code: `C${n}` } } };
      return { kind: "json", value: { v: 1, rid, state: "done", data: { linked: true } } };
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

test("createClient skips the upload without input", async () => {
  const { transport, log } = fakeTransport({
    get: (name) => ({ kind: "json", value: { state: "done", rid: /_([a-z0-9]{12})\.json/.exec(name)[1], data: 5 } }),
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
        setTimeout(() => resolve({ kind: "json", value: { state: "done", rid: /_([a-z0-9]{12})\.json/.exec(name)[1], data: 1 } }), 100),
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
});

test("annotate and stripMeta round-trip the saved shape", () => {
  const cfg = sampleConfig();
  const annotated = annotate(cfg);
  assert.equal(annotated.rules[0].$orig, "qb");
  assert.equal(annotated.channels[1].headers[0].$orig, "Authorization");
  assert.deepEqual(stripMeta(annotated), cfg);
  assert.equal(differs(annotated, cfg), false);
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
  assert.deepEqual([...withAuth(plex, "plex_tv", none)[1]], ["apps/plex/token"]);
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

test("a replay shows each step at least half a second and fits long runs", () => {
  const step = (ms, stage = "sync") => ({ id: "s", name: "", type: "http", stage, status: "ok", message: "", attempts: 1, ms });
  assert.deepEqual(replayDurations([step(0), step(1200), step(40)]), [500, 1200, 500]);
  // 15 s recorded: scaled to 6 s in total, the short steps still get their half second.
  assert.deepEqual(replayDurations([step(15000), step(0)]), [6000, 500]);
  const d = [500, 1200];
  assert.equal(replayCursor(d, 0), -1);
  assert.equal(replayCursor(d, REPLAY_LEAD_MS), 0);
  assert.equal(replayCursor(d, REPLAY_LEAD_MS + 500), 1);
  assert.equal(replayCursor(d, REPLAY_LEAD_MS + 1700), 2, "holds the finished replay");
  assert.equal(replayCursor(d, REPLAY_LEAD_MS + 1700 + REPLAY_HOLD_MS), null);
  assert.equal(canReplay(null), false);
  assert.equal(canReplay({ time: 1, kind: "mapped", addr: null, old: null, ok: true, steps: [step(1)], finished: 1 }), true);
  // Events from before 0.4.0 have no stages.
  assert.equal(canReplay({ time: 1, kind: "mapped", addr: null, old: null, ok: true, steps: [step(1, "")], finished: 1 }), false);
});
