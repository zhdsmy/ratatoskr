// The verdict of the network test, without a browser.
import assert from "node:assert/strict";
import { test } from "node:test";
import { netVerdict } from "../src/core/net.ts";
import { en } from "../src/i18n/en.ts";
import { zhCN } from "../src/i18n/zh-CN.ts";

test("the network verdict comes from the mapping alone", () => {
  assert.equal(netVerdict({ mapping: "independent" }), "yes");
  assert.equal(netVerdict({ mapping: "dependent" }), "no");
  for (const mapping of ["unknown", "", "something new"]) assert.equal(netVerdict({ mapping }), "unknown", mapping);
  // The test failed: there is no report.
  assert.equal(netVerdict(undefined), "unknown");
  // The router's own firewall decides what `filtering` and the NAT type say.
  for (const filtering of ["independent", "address", "address_port", "unsupported", "unknown"]) {
    for (const nat_type of [0, 1, 2, 3, 4]) {
      assert.equal(netVerdict({ mapping: "independent", filtering, nat_type }), "yes");
      assert.equal(netVerdict({ mapping: "dependent", filtering, nat_type }), "no");
      assert.equal(netVerdict({ mapping: "unknown", filtering, nat_type }), "unknown");
    }
  }
});

test("no text of the network test says the internet can reach a device", () => {
  for (const [key, text] of Object.entries(zhCN)) {
    if (!/^(net|diag|nat)\./.test(key)) continue;
    assert.doesNotMatch(text, /外网.{0,4}(可以|能|可|已).{0,4}(访问|连)/, key);
    assert.doesNotMatch(en[key], /reach|accessible/i, key);
  }
});
