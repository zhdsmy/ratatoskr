import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { en } from "../src/i18n/en.ts";
import { zhCN } from "../src/i18n/zh-CN.ts";

const CJK = /[　-〿㐀-鿿＀-￯]/u;
// Language names are shown in their own language in both dictionaries.
const NATIVE_NAMES = new Set(["header.language.zhCN"]);
const placeholders = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

test("zh-CN and en have the same keys", () => {
  const zh = Object.keys(zhCN).sort();
  const enKeys = Object.keys(en).sort();
  assert.deepEqual(enKeys.filter((k) => !(k in zhCN)), [], "keys only in en");
  assert.deepEqual(zh.filter((k) => !(k in en)), [], "keys only in zh-CN");
});

test("both dictionaries use the same placeholders", () => {
  for (const key of Object.keys(zhCN)) {
    assert.deepEqual(placeholders(en[key]), placeholders(zhCN[key]), key);
  }
});

test("no CJK text in the English dictionary", () => {
  for (const [key, value] of Object.entries(en)) {
    if (NATIVE_NAMES.has(key)) continue;
    assert.doesNotMatch(value, CJK, key);
  }
});

test("no empty translations", () => {
  for (const [key, value] of Object.entries(zhCN)) assert.notEqual(value.trim(), "", `zh-CN ${key}`);
  for (const [key, value] of Object.entries(en)) assert.notEqual(value.trim(), "", `en ${key}`);
});

test("every contract code has a translation", () => {
  const issues = [
    "unsupported_schema", "required", "invalid_id", "duplicate_id", "duplicate_port", "invalid_name",
    "invalid_port", "invalid_interface", "invalid_server", "invalid_url", "invalid_lan_ip", "invalid_value",
    "invalid_template", "out_of_range", "too_long", "too_many", "unknown_channel",
  ];
  for (const code of issues) assert.ok(`issue.${code}` in zhCN, `issue.${code}`);
  for (const code of ["bridge_bad_request", "bridge_backend_missing", "bridge_crashed", "bridge_dbus"]) {
    assert.ok(`err.${code}` in zhCN, `err.${code}`);
  }
  for (const name of ["daemon", "config", "wan", "clock", "tools", "forward", "vts", "port", "ssh", "dnat"]) {
    assert.ok(`check.${name}` in zhCN, `check.${name}`);
  }
  for (const phase of ["starting", "mapped", "failing"]) assert.ok(`phase.${phase}` in zhCN, phase);
  for (const kind of ["mapped", "changed", "resync"]) assert.ok(`event.${kind}` in zhCN, kind);
});

async function sources(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await sources(path)));
    else if (/\.tsx?$/.test(entry.name) && !path.includes("i18n")) out.push(path);
  }
  return out;
}

test("every literal key used in the source exists", async () => {
  const missing = [];
  const root = new URL("../src/", import.meta.url).pathname;
  for (const file of await sources(root)) {
    const text = await readFile(file, "utf8");
    for (const m of text.matchAll(/\bt\(\s*"([a-zA-Z0-9_.]+)"/g)) {
      if (!(m[1] in zhCN)) missing.push(`${file.slice(root.length)}: ${m[1]}`);
    }
    // No hard-coded CJK outside the dictionaries (comments excluded). main.tsx
    // holds the bilingual messages shown before React and the dictionaries load.
    if (file.endsWith("main.tsx")) continue;
    const code = text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    assert.doesNotMatch(code, CJK, `CJK literal in ${file.slice(root.length)}`);
  }
  assert.deepEqual(missing, []);
});
