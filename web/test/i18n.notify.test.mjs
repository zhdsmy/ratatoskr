// Keys the notifications and the settings builds from a value at run time. A literal t("…") is checked
// by i18n.test.mjs; a key put together from a value is only found here.
import assert from "node:assert/strict";
import { test } from "node:test";
import { zhCN } from "../src/i18n/zh-CN.ts";

test("every key built from a value exists (notify)", () => {
  const keys = [];
  for (const ev of ["success", "failure", "down", "up"]) keys.push(`notify.event.${ev}`, `notify.event.${ev}Desc`);
  for (const kind of ["explicit", "inherited", "alerts", "alertsDefault"]) keys.push(`ref.kind.${kind}`);
  for (const state of ["disabled", "review"]) keys.push(`ref.state.${state}`);
  keys.push("test.conflict", "test.conflictDesc", "channel.webhook.testWarn");
  assert.deepEqual(keys.filter((k) => !(k in zhCN)), []);
});
