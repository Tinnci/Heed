import test from "node:test";
import assert from "node:assert/strict";
import { createShownTracker } from "../src/shown-tracker.ts";

function harness(reject = false) {
  let active = true,
    callback,
    clock = 0,
    serial = 0;
  const jobs = new Map(),
    calls = [],
    errors = [];
  const tracker = createShownTracker({
    active: () => active,
    async record(id) {
      calls.push(id);
      if (reject) throw new Error("lost reply");
    },
    failed() {
      errors.push("warning");
    },
    observe(next) {
      callback = next;
      return { observe() {}, disconnect() {} };
    },
    schedule(fn, delay) {
      const id = ++serial;
      jobs.set(id, { fn, at: clock + delay });
      return id;
    },
    cancel(id) {
      jobs.delete(id);
    },
  });
  return {
    tracker,
    calls,
    errors,
    row(id = "mail") {
      return { id, element: { isConnected: true } };
    },
    visible(row, ratio = 1) {
      callback([{ target: row.element, isIntersecting: ratio > 0, intersectionRatio: ratio }]);
    },
    tick(ms) {
      clock += ms;
      for (const [id, job] of [...jobs])
        if (job.at <= clock) {
          jobs.delete(id);
          job.fn();
        }
    },
    active(value) {
      active = value;
      tracker.refresh();
    },
    staleCallback() {
      return callback;
    },
  };
}

test("requires half visibility for 500ms; merely loading rows does not log", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  h.tick(1000);
  h.visible(row, 0.49);
  h.tick(1000);
  assert.deepEqual(h.calls, []);
  h.visible(row, 0.5);
  h.tick(499);
  assert.deepEqual(h.calls, []);
  h.tick(1);
  assert.deepEqual(h.calls, ["mail"]);
});

test("leaving viewport resets continuous dwell", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  h.visible(row);
  h.tick(400);
  h.visible(row, 0);
  h.tick(500);
  assert.deepEqual(h.calls, []);
  h.visible(row);
  h.tick(500);
  assert.deepEqual(h.calls, ["mail"]);
});

test("backgrounding cancels dwell and foregrounding starts fresh", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  h.visible(row);
  h.tick(400);
  h.active(false);
  h.tick(1000);
  assert.deepEqual(h.calls, []);
  h.active(true);
  h.visible(row);
  h.tick(499);
  assert.deepEqual(h.calls, []);
  h.tick(1);
  assert.deepEqual(h.calls, ["mail"]);
});

test("redraws and duplicate observer notifications do not multiply shown", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  h.visible(row);
  h.visible(row);
  h.tick(500);
  const replacement = h.row();
  h.tracker.replace([replacement]);
  h.visible(replacement);
  h.tick(500);
  assert.deepEqual(h.calls, ["mail"]);
});

test("removed rows and stale callbacks cannot log", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  const old = h.staleCallback();
  h.visible(row);
  h.tracker.replace([]);
  old([{ target: row.element, isIntersecting: true, intersectionRatio: 1 }]);
  h.tick(500);
  assert.deepEqual(h.calls, []);
  h.tracker.replace([row]);
  h.visible(row);
  row.element.isConnected = false;
  h.tick(500);
  assert.deepEqual(h.calls, []);
});

test("failed receipt warns and is not automatically retried", async () => {
  const h = harness(true),
    row = h.row();
  h.tracker.replace([row]);
  h.visible(row);
  h.tick(500);
  await Promise.resolve();
  await Promise.resolve();
  h.tracker.replace([row]);
  h.visible(row);
  h.tick(500);
  assert.deepEqual(h.calls, ["mail"]);
  assert.deepEqual(h.errors, ["warning"]);
});

test("dispose cancels pending events", () => {
  const h = harness(),
    row = h.row();
  h.tracker.replace([row]);
  h.visible(row);
  h.tracker.dispose();
  h.tick(500);
  assert.deepEqual(h.calls, []);
});
