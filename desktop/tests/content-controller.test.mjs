import test from "node:test";
import assert from "node:assert/strict";
import { createContentController } from "../src/content-controller.ts";

test("late manifest and document replies cannot cross selections", async () => {
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const c = createContentController(
    async () => gate,
    () => {},
  );
  c.select("old");
  const pending = c.refresh();
  c.select("new");
  release({ entry_id: "old", documents: [], coverage: { state: "complete" } });
  await pending;
  assert.equal(c.snapshot().entry, "new");
  assert.equal(c.snapshot().manifest, null);
  c.dispose();
});

test("source navigation and continuation carry entry and source version", async () => {
  const calls = [];
  const c = createContentController(
    async (method, params) => {
      calls.push([method, params]);
      if (method === "get_content_manifest") return { source_version: 7, documents: [] };
      return { id: "doc", source_version: 7, next_offset: 4000, text: "text" };
    },
    () => {},
  );
  c.select("entry");
  await c.refresh();
  await c.read("doc");
  await c.more();
  assert.deepEqual(calls[2], [
    "read_document",
    { entry_id: "entry", id: "doc", offset: 4000, max_chars: 4000, if_source_version: 7 },
  ]);
  await c.openHit({
    entry_id: "other",
    document_id: "hit",
    source_version: 9,
    locator: { start: 123 },
  });
  assert.deepEqual(calls[3], [
    "read_document",
    { entry_id: "other", id: "hit", offset: 123, max_chars: 4000, if_source_version: 9 },
  ]);
  assert.equal(c.snapshot().entry, "other");
});

test("cancel uses the independent core control method and retains readable content", async () => {
  const calls = [];
  const c = createContentController(
    async (method, _params) => {
      calls.push(method);
      return { cancelled: 1 };
    },
    () => {},
  );
  c.select("entry");
  await c.cancelJobs();
  assert.deepEqual(calls, ["cancel_index_jobs"]);
  assert.equal(c.snapshot().error, "");
});

test("evidence is explicit, body default, attachment opt-in and source fenced", async () => {
  const calls = [];
  const packet = {
    packet_id: "packet",
    source_version: 7,
    passages: [],
    omissions: [{ reason: "unavailable_text" }],
    coverage: { selected_text_complete: false },
  };
  const c = createContentController(
    async (m, p) => {
      calls.push([m, p]);
      return m === "get_content_manifest" ? { source_version: 7 } : packet;
    },
    () => {},
  );
  c.select("e");
  assert.equal(calls.length, 0);
  await c.refresh();
  await c.prepareEvidence();
  assert.deepEqual(calls[1], [
    "get_message_evidence",
    {
      entry_id: "e",
      include_body: true,
      attachment_ids: [],
      if_source_version: 7,
      max_passages: 8,
      max_documents: 8,
      max_chars: 8000,
    },
  ]);
  assert.equal(c.snapshot().evidence.coverage.selected_text_complete, false);
  assert.equal(c.snapshot().evidence.omissions[0].reason, "unavailable_text");
  await c.prepareEvidence(["chosen"]);
  assert.deepEqual(calls[2][1].attachment_ids, ["chosen"]);
  c.invalidateEvidence();
  assert.equal(c.snapshot().evidence, null);
});

test("evidence unavailable sources do not issue a request", async () => {
  const calls = [];
  const c = createContentController(
    async (m, _p) => {
      calls.push(m);
      return { coverage: { state: "not_cached" } };
    },
    () => {},
  );
  c.select("e");
  await c.refresh();
  await c.prepareEvidence(["a"]);
  assert.deepEqual(calls, ["get_content_manifest"]);
});

test("evidence late replies cannot cross entry, attachment scope, or lifetime", async () => {
  for (const boundary of ["selection", "scope", "dispose"]) {
    let release;
    const gate = new Promise((r) => (release = r));
    const c = createContentController(
      async (m) => (m === "get_content_manifest" ? { source_version: 4 } : gate),
      () => {},
    );
    c.select("e");
    await c.refresh();
    const pending = c.prepareEvidence(["a"]);
    if (boundary === "selection") c.select("other");
    else if (boundary === "scope") c.invalidateEvidence();
    else c.dispose();
    release({ packet_id: "old" });
    await pending;
    assert.equal(c.snapshot().evidence, null, boundary);
  }
});

test("source change errors preserve source fence and cannot publish stale evidence", async () => {
  const c = createContentController(
    async (m, p) => {
      if (m === "get_content_manifest") return { source_version: 2 };
      assert.equal(p.if_source_version, 2);
      throw new Error("SOURCE_CHANGED");
    },
    () => {},
  );
  c.select("e");
  await c.refresh();
  await c.prepareEvidence();
  assert.equal(c.snapshot().evidence, null);
  assert.equal(c.snapshot().error, "SOURCE_CHANGED");
});
