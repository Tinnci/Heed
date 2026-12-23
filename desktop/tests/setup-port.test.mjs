import test from "node:test";
import assert from "node:assert/strict";
import { createSetupPort } from "../src/setup-port.ts";

test("untouched ports follow transport defaults in both directions", () => {
  const port = createSetupPort();
  assert.equal(port.select("start_tls"), "143");
  assert.equal(port.select("implicit_tls"), "993");
  assert.equal(port.select("local_plaintext"), "143");
});
test("any manual port edit prevents later transport changes from replacing it", () => {
  const port = createSetupPort();
  port.edited();
  assert.equal(port.select("start_tls"), undefined);
  assert.equal(port.select("implicit_tls"), undefined);
});
