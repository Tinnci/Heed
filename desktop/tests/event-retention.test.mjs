import test from "node:test";
import assert from "node:assert/strict";
import { createEventRetention } from "../src/event-retention.ts";

function result(days, dryRun) {
  return {
    kind: "shown",
    keep_days: days,
    before_ms: 1234,
    dry_run: dryRun,
    eligible: 3,
    deleted: dryRun ? 0 : 3,
  };
}
function harness(request = async (days, dryRun) => result(days, dryRun)) {
  let state;
  const calls = [];
  const flow = createEventRetention({
    request(days, dryRun) {
      calls.push([days, dryRun]);
      return request(days, dryRun);
    },
    changed(value) {
      state = value;
    },
  });
  return {
    flow,
    calls,
    get state() {
      return state;
    },
  };
}

test("requires preview before explicit apply and clears it after completion", async () => {
  const h = harness();
  await h.flow.run(90, true);
  assert.deepEqual(h.calls, []);
  await h.flow.run(90);
  assert.equal(h.state.preview.eligible, 3);
  await h.flow.run(90, true);
  await h.flow.run(90, true);
  assert.deepEqual(h.calls, [
    [90, true],
    [90, false],
  ]);
  assert.equal(h.state.preview, null);
  assert.match(h.state.message, /已删除 3/);
});

test("changed days, invalid input and closing invalidate permission to apply", async () => {
  for (const invalidate of [
    (h) => h.flow.invalidate(),
    (h) => h.flow.run(NaN),
    (h) => h.flow.run(0),
    (h) => h.flow.run(3651),
    (h) => h.flow.run(1.5),
  ]) {
    const h = harness();
    await h.flow.run(90);
    await invalidate(h);
    await h.flow.run(90, true);
    assert.deepEqual(h.calls, [[90, true]]);
  }
  const h = harness();
  await h.flow.run(90);
  await h.flow.run(30, true);
  assert.deepEqual(h.calls, [[90, true]]);
});

test("duplicate requests and stale previews cannot authorize deletion", async () => {
  let resolve;
  const h = harness(
    () =>
      new Promise((yes) => {
        resolve = yes;
      }),
  );
  const pending = h.flow.run(90);
  await h.flow.run(90);
  await h.flow.run(90, true);
  h.flow.invalidate();
  resolve(result(90, true));
  await pending;
  await h.flow.run(90, true);
  assert.equal(h.calls.length, 1);
  assert.equal(h.state.preview, null);
  assert.equal(h.state.busy, false);
});

test("lost apply receipt requires fresh preview and never auto-retries", async () => {
  const h = harness(async (days, dryRun) => {
    if (!dryRun) throw new Error("lost receipt");
    return result(days, dryRun);
  });
  await h.flow.run(90);
  await h.flow.run(90, true);
  assert.match(h.state.message, /可能已生效/);
  await h.flow.run(90, true);
  assert.equal(h.calls.length, 2);
  await h.flow.run(90);
  assert.equal(h.state.preview.eligible, 3);
});

test("failed, mismatched and empty previews do not enable cleanup", async () => {
  for (const request of [
    async () => {
      throw new Error("offline core");
    },
    async () => result(30, true),
    async () => result(90, false),
    async () => ({ ...result(90, true), eligible: 0 }),
  ]) {
    const h = harness(request);
    await h.flow.run(90);
    await h.flow.run(90, true);
    assert.equal(h.calls.length, 1);
    assert.equal(h.state.busy, false);
  }
});

test("closing during apply preserves uncertainty and blocks duplicate cleanup", async () => {
  let finish;
  const h = harness((days, dryRun) =>
    dryRun
      ? Promise.resolve(result(days, true))
      : new Promise((resolve) => {
          finish = resolve;
        }),
  );
  await h.flow.run(90);
  const pending = h.flow.run(90, true);
  h.flow.invalidate();
  await h.flow.run(90, true);
  finish(result(90, false));
  await pending;
  assert.equal(h.calls.length, 2);
  assert.equal(h.state.preview, null);
  assert.equal(h.state.busy, false);
  assert.match(h.state.message, /可能已生效/);
});
