// Keys the shell, the home, the rule editor and the run record builds from a value at run time. A literal t("…") is checked
// by i18n.test.mjs; a key put together from a value is only found here.
import assert from "node:assert/strict";
import { test } from "node:test";
import { HOME_CODES, PROBLEM_CODES } from "../src/core/format.ts";
import { zhCN } from "../src/i18n/zh-CN.ts";

test("every key built from a value exists (home)", () => {
  const keys = [];
  for (const type of ["notify", "http", "gist", "ssh", "script", "app", "dnat"]) keys.push(`step.type.${type}`);
  for (const stage of ["sync", "publish", "notify"]) keys.push(`stage.${stage}`, `stage.${stage}Desc`);
  for (const mode of ["none", "fixed", "follow"]) {
    keys.push(`dnat.mode.${mode}`, `rule.dnat.${mode}Desc`, `rule.between.${mode}`);
  }
  for (const type of ["http", "gist", "ssh", "script", "app"]) keys.push(`rule.effect.${type}`);
  for (const mode of ["default", "off"]) keys.push(`events.alerts.${mode}`);
  // Run summary codes (core/format.ts runSummary).
  const linkage = ["running", "blocked", "none", "failed", "staleFailed", "review", "skipped", "legacy", "ok", "staleOk"];
  for (const code of linkage) keys.push(`summary.linkage.${code}`, `summary.badge.${code}`);
  for (const code of ["queued", "failed", "partial", "review"]) keys.push(`summary.badge.notice.${code}`);
  for (const kind of ["delivered", "failed", "queued", "review"]) keys.push(`summary.count.${kind}`);
  for (const conflict of ["self", "external"]) keys.push(`conflict.${conflict}`);
  const mapping = ["unknown", "offline", "none", "disabled", "mapped", "starting", "down", "failing", "conflict", "error"];
  for (const code of mapping) keys.push(zhCN[`summary.mapping.${code}`] ? `summary.mapping.${code}` : `phase.${code}`);
  // The home page's conclusion and what it asks the user to do (core/format.ts homeState).
  for (const code of HOME_CODES) keys.push(`overview.home.${code}`);
  for (const code of PROBLEM_CODES) keys.push(`overview.todo.${code}`, `overview.todo.${code}.next`);
  for (const mode of ["global", "custom", "off"]) keys.push(`rule.alerts.${mode}`);
  assert.deepEqual(keys.filter((k) => !(k in zhCN)), []);
});
