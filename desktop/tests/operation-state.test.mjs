import test from "node:test";
import assert from "node:assert/strict";
import { describeOperation } from "../src/operation-state.ts";

test("only confirmed/conflict are terminal; unknown codes stay guarded", () => {
  for (const state of ["pending", "in_flight", "outcome_unknown", "future_state"]) {
    assert.equal(describeOperation(state, true).pending, true);
  }
  for (const state of ["remote_confirmed", "conflict"]) {
    assert.equal(describeOperation(state, true).pending, false);
  }
});

test("offline uncertainty never claims active reconciliation or success", () => {
  const offline = describeOperation("outcome_unknown", false);
  assert.match(offline.description, /重新连接后核对/);
  assert.match(offline.description, /不会盲目重发/);
  assert.match(describeOperation("in_flight", true).description, /尚未确认成功/);
  assert.match(describeOperation("remote_confirmed", false).description, /此前/);
});
