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
import {
  actionSecrets,
  annotate,
  appSecrets,
  isLanIpv4,
  ruleFromApp,
  urlHostPort,
  channelSecrets,
  clearList,
  differs,
  fieldIssues,
  issuesUnder,
  lines,
  newAction,
  newRule,
  secretState,
  slugify,
  stripMeta,
  uniqueId,
  unclaimed,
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

// ---- config helpers -------------------------------------------------------------

function sampleConfig() {
  return {
    schema: 1,
    general: { wan_interface: "", stun_servers: ["stun.example.net:3478"], keepalive_hosts: [], validate: true },
    notify: {
      channels: ["bark"], update: true, failure: true, down: true, up: true, down_after: 300,
      templates: { update: { title: "", body: "" }, failure: { title: "", body: "" }, down: { title: "", body: "" }, up: { title: "", body: "" } },
    },
    apps: [
      { id: "qb", name: "qBittorrent", type: "qbittorrent", url: "http://192.168.77.10:8080", username: "admin", password: "", interval: 600 },
      { id: "plex", name: "Plex", type: "plex", url: "http://192.168.77.20:32400", token: "", interval: 600 },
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
        notify: true,
        actions: [
          { id: "gist", name: "", type: "gist", enabled: true, port_sync: false, stop_on_failure: false, retries: 2, timeout: 20, review: false, gist_id: "a", token: "", file: "f", content: "" },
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
  const action = newAction("notify", ["notify"], "bark");
  assert.equal(action.id, "notify-2");
  assert.equal(action.channel, "bark");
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
  const saved = new Set(["channels/bark/key", "channels/hook/headers/Authorization", "rules/qb/actions/gist/token"]);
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
  const gist = actionSecrets(renamed, renamed.actions[0]);
  assert.equal(gist[0].path, "rules/qbit/actions/gist/token");
  assert.equal(gist[0].origPath, "rules/qb/actions/gist/token");
  assert.equal(secretState(gist[0], saved, none), "moved");

  const header = { ...cfg.channels[1], headers: [{ ...cfg.channels[1].headers[0], name: "X-Token" }] };
  assert.equal(secretState(channelSecrets(header)[1], saved, none), "moved");

  const fresh = { ...cfg.channels[0], $orig: undefined };
  assert.equal(secretState(channelSecrets(fresh)[0], saved, none), "empty");

  assert.deepEqual(clearList(new Set(["channels/bark/key", "channels/gone/key"]), saved), ["channels/bark/key"]);

  const [qbPass] = appSecrets(cfg.apps[0]);
  assert.deepEqual([qbPass.field, qbPass.path], ["password", "apps/qb/password"]);
  assert.equal(secretState(qbPass, new Set(["apps/qb/password"]), none), "saved");
  assert.equal(secretState(appSecrets({ ...cfg.apps[0], id: "qb2" })[0], new Set(["apps/qb/password"]), none), "moved");
  assert.equal(appSecrets(cfg.apps[1])[0].path, "apps/plex/token");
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
  assert.equal(qb.actions.length, 1);
  assert.equal(qb.actions[0].type, "app");
  assert.equal(qb.actions[0].app, "qb");
  assert.equal(qb.actions[0].port_sync, true);
  assert.equal(qb.actions[0].stop_on_failure, true);

  const plex = ruleFromApp(cfg, cfg.apps[1]);
  assert.deepEqual(plex.dnat, { mode: "fixed", host: "192.168.77.20", port: 32400 });
  // A host name is not a DNAT target.
  assert.deepEqual(ruleFromApp(cfg, cfg.apps[2]).dnat, { mode: "follow", host: "", port: 0 });
});

test("issue helpers split paths by editor and field", () => {
  const issues = [
    { path: "rules.0.local_port", code: "invalid_port" },
    { path: "rules.0.stun_servers.2", code: "invalid_server" },
    { path: "rules.0.stun_servers", code: "too_many" },
    { path: "rules.0.actions.1.url", code: "invalid_url" },
    { path: "rules.1.id", code: "duplicate_id" },
    { path: "rules.10.id", code: "invalid_id" },
  ];
  const map = issuesUnder(issues, "rules.0");
  assert.deepEqual(map.get("local_port"), ["invalid_port"]);
  assert.deepEqual(map.get("actions.1.url"), ["invalid_url"]);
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
