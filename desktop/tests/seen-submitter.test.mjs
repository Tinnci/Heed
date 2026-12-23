import test from "node:test";
import assert from "node:assert/strict";
import { createSeenSubmitter } from "../src/seen-submitter.ts";

function harness(overrides = {}) {
  let serial = 0;
  const sends = [],
    finds = [];
  const submitter = createSeenSubmitter({
    newId: () => `command-${++serial}`,
    async send(intent) {
      sends.push(intent);
      throw new Error("lost reply");
    },
    async find(id) {
      finds.push(id);
      return null;
    },
    ...overrides,
  });
  return { submitter, sends, finds };
}

test("lost local reply is resolved by querying the same command without resending", async () => {
  const h = harness({
    async find(command_id) {
      return { command_id, status: "pending" };
    },
  });
  await assert.rejects(h.submitter.submit("mail", true));
  assert.equal(h.submitter.uncertain("mail"), true);
  const recovered = await h.submitter.submit("mail", false);
  assert.equal(recovered.command_id, "command-1");
  assert.equal(h.sends.length, 1);
  assert.equal(h.submitter.uncertain("mail"), false);
});

test("missing operation retries with the original ID and desired state", async () => {
  const h = harness();
  await assert.rejects(h.submitter.submit("mail", true));
  await assert.rejects(h.submitter.submit("mail", false));
  assert.deepEqual(h.finds, ["command-1"]);
  assert.deepEqual(h.sends, [
    { command_id: "command-1", entry_id: "mail", seen: true },
    { command_id: "command-1", entry_id: "mail", seen: true },
  ]);
});

test("failed reconciliation does not resend and retains retry intent", async () => {
  const h = harness({
    async find() {
      throw new Error("query failed");
    },
  });
  await assert.rejects(h.submitter.submit("mail", true));
  await assert.rejects(h.submitter.submit("mail", false));
  assert.equal(h.sends.length, 1);
  assert.equal(h.submitter.uncertain("mail"), true);
});

test("simultaneous submits share one immutable intent", async () => {
  let resolve;
  const h = harness({
    send: () =>
      new Promise((yes) => {
        resolve = yes;
      }),
  });
  const first = h.submitter.submit("mail", true);
  const second = h.submitter.submit("mail", false);
  assert.equal(first, second);
  await Promise.resolve();
  resolve({ command_id: "command-1" });
  await first;
  assert.equal(h.submitter.uncertain("mail"), false);
});

test("another message and another operation cannot clear the uncertain intent", async () => {
  const h = harness();
  await assert.rejects(h.submitter.submit("a", true));
  await assert.rejects(h.submitter.submit("b", false));
  h.submitter.acknowledge("a", { command_id: "command-2" });
  assert.equal(h.submitter.uncertain("a"), true);
  h.submitter.acknowledge("a", { command_id: "command-1" });
  assert.equal(h.submitter.uncertain("a"), false);
  assert.equal(h.submitter.uncertain("b"), true);
});

test("a mismatched receipt is rejected without losing original retry key", async () => {
  const h = harness({
    async send() {
      return { command_id: "wrong" };
    },
  });
  await assert.rejects(h.submitter.submit("mail", true), /回执不匹配/);
  assert.equal(h.submitter.uncertain("mail"), true);
});

test("invalidated reconciliation cannot send but explicit retry keeps its intent", async () => {
  let resolve,
    current = true;
  const h = harness({
    find: () =>
      new Promise((yes) => {
        resolve = yes;
      }),
  });
  await assert.rejects(h.submitter.submit("mail", true));
  const retry = h.submitter.submit("mail", false, () => current);
  await Promise.resolve();
  current = false;
  resolve(null);
  await assert.rejects(retry, /视图已失效/);
  assert.equal(h.sends.length, 1);
  assert.equal(h.submitter.uncertain("mail"), true);
  const explicit = h.submitter.submit("mail", false);
  await Promise.resolve();
  resolve(null);
  await assert.rejects(explicit, /lost reply/);
  assert.deepEqual(h.sends[1], h.sends[0]);
});
