import test from "node:test";
import assert from "node:assert/strict";
import { createWorkspacePreview } from "../src/workspace-preview-model.ts";

test("comparison candidates use independent controller data, queries, pending operations and events", async () => {
  const left = createWorkspacePreview(() => {}),
    right = createWorkspacePreview(() => {});
  try {
    await Promise.all([left.mail.start(), right.mail.start()]);
    assert.equal(left.mail.snapshot().list.messages.length, 12);
    assert.equal(left.mail.snapshot().selected, null);
    assert.equal(left.diagnostics().events.length, 0);
    await left.mail.open("preview-1");
    assert.equal(right.mail.snapshot().selected, null);
    await left.mail.markSeen();
    assert.equal(left.diagnostics().operations[0].status, "pending");
    assert.equal(left.mail.snapshot().reader.seenDisabled, true);
    assert.match(left.mail.snapshot().reader.operation, /离线|本地/);
    assert.equal(right.diagnostics().operations.length, 0);
    assert.equal(right.diagnostics().events.length, 0);
    await left.mail.search("联调 API");
    assert.deepEqual(
      left.mail.snapshot().list.messages.map((row) => row.id),
      ["preview-2"],
    );
    assert.equal(left.mail.snapshot().selected.id, "preview-1");
    assert.equal(right.mail.snapshot().list.messages.length, 12);
    assert.equal(left.mail.snapshot().list.query, "联调 API");
    const before = left.diagnostics();
    left.dispose();
    await left.mail.search("");
    await left.mail.open("preview-2");
    await left.mail.markSeen();
    assert.deepEqual(left.diagnostics(), before);
    await right.mail.open("preview-2");
    assert.equal(right.diagnostics().events.length, 1);
    const fresh = createWorkspacePreview(() => {});
    try {
      await fresh.mail.start();
      assert.equal(fresh.mail.snapshot().selected, null);
      assert.equal(fresh.diagnostics().operations.length, 0);
    } finally {
      fresh.dispose();
    }
  } finally {
    left.dispose();
    right.dispose();
  }
});

test("offline preview distinguishes uncached and empty body without fetching or changing Seen", async () => {
  const sample = createWorkspacePreview(() => {});
  try {
    await sample.mail.start();
    await sample.mail.open("preview-4");
    assert.match(sample.mail.snapshot().reader.body, /尚未缓存/);
    await sample.mail.open("preview-7");
    assert.equal(sample.mail.snapshot().reader.body, "");
    await sample.mail.search("不会自动标为已读");
    assert.deepEqual(
      sample.mail.snapshot().list.messages.map((row) => row.id),
      ["preview-1"],
    );
    assert.equal(sample.diagnostics().events.length, 2);
    assert.ok(
      !sample
        .diagnostics()
        .calls.some((method) => ["fetch_body", "set_seen", "sync_now"].includes(method)),
    );
    assert.equal(sample.mail.service().canSync, false);
  } finally {
    sample.dispose();
  }
});

for (const method of ["search", "get_message", "set_seen"])
  for (const failure of [false, true]) {
    test(`preview ${method} late ${failure ? "failure" : "success"} after dispose cannot publish or continue`, async () => {
      let held = false,
        release,
        reject,
        entered,
        publications = 0,
        opened = 0;
      const gate = new Promise((resolve, no) => {
        release = resolve;
        reject = no;
      });
      const waiting = new Promise((resolve) => {
        entered = resolve;
      });
      const old = createWorkspacePreview(
        () => publications++,
        () => opened++,
        async (name) => {
          if (held && name === method) {
            entered();
            await gate;
          }
        },
      );
      const other = createWorkspacePreview(() => {});
      try {
        await Promise.all([old.mail.start(), other.mail.start()]);
        if (method === "set_seen") await old.mail.open("preview-1");
        held = true;
        const work =
          method === "search"
            ? old.mail.search("联调")
            : method === "get_message"
              ? old.mail.open("preview-2", true)
              : old.mail.markSeen();
        await waiting; // The real preview port has accepted this request.
        old.dispose();
        const before = [old.diagnostics(), publications, opened];
        if (failure) reject(new Error("synthetic delayed reply"));
        else release();
        await work;
        assert.deepEqual([old.diagnostics(), publications, opened], before);
        if (method === "set_seen")
          assert.equal(
            old.diagnostics().operations.length,
            1,
            "disposal does not undo an accepted operation",
          );
        await other.mail.open("preview-3");
        assert.equal(other.mail.snapshot().selected.id, "preview-3");
        const fresh = createWorkspacePreview(() => {});
        try {
          await fresh.mail.start();
          assert.equal(fresh.mail.snapshot().selected, null);
          assert.equal(fresh.diagnostics().operations.length, 0);
        } finally {
          fresh.dispose();
        }
      } finally {
        old.dispose();
        other.dispose();
      }
    });
  }
