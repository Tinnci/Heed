import test from "node:test";
import assert from "node:assert/strict";
import { createIntelligenceController } from "../src/intelligence-controller.ts";
const capabilities = [
  "get_background_indexing",
  "set_background_indexing",
  "get_semantic_status",
  "search_content",
  "read_document",
];
const deferred = () => {
  let resolve;
  const promise = new Promise((r) => {
    resolve = r;
  });
  return { promise, resolve };
};
const page = (id, cursor = null) => ({
  items: [{ entry_id: id }],
  page: { next_cursor: cursor },
  meta: { coverage: {} },
});

test("pause persists via core and late status cannot replace a newer setting", async () => {
  const old = deferred();
  const calls = [];
  const c = createIntelligenceController(
    async (method, params) => {
      calls.push([method, params]);
      if (method === "get_background_indexing") return old.promise;
      if (method === "set_background_indexing")
        return { mode: params.mode, automatic_processing: false };
      return { available_in_binary: false, model_id: null };
    },
    () => {},
  );
  c.capabilities(capabilities);
  const refresh = c.refresh();
  await c.refresh("paused");
  old.resolve({ mode: "running" });
  await refresh;
  assert.equal(c.snapshot().background.mode, "paused");
  assert.ok(calls.some(([m, p]) => m === "set_background_indexing" && p.mode === "paused"));
  assert.equal(c.hybridAvailable(), false);
});

test("capabilities and configured local model gate semantic search", async () => {
  const calls = [];
  const c = createIntelligenceController(
    async (m, _p) => {
      calls.push(m);
      return m === "get_semantic_status"
        ? { available_in_binary: true, model_id: "model" }
        : page("a");
    },
    () => {},
  );
  await c.search("x", "lexical");
  assert.deepEqual(calls, []);
  c.capabilities(capabilities);
  await c.search("x", "hybrid");
  assert.deepEqual(calls, []);
  await c.refresh();
  assert.equal(c.hybridAvailable(), true);
  await c.search("x", "hybrid");
  assert.equal(calls.at(-1), "search_content");
});

test("new searches and profile resets reject obsolete pages", async () => {
  const old = deferred();
  const c = createIntelligenceController(
    async (m, p) => (p.query === "old" ? old.promise : page("new")),
    () => {},
  );
  c.capabilities(capabilities);
  const pending = c.search("old", "lexical");
  await c.search("new", "lexical");
  old.resolve(page("old"));
  await pending;
  assert.equal(c.snapshot().page.items[0].entry_id, "new");
  const gate = deferred();
  const other = createIntelligenceController(
    async () => gate.promise,
    () => {},
  );
  other.capabilities(capabilities);
  const late = other.search("x", "lexical");
  other.capabilities([]);
  gate.resolve(page("old-profile"));
  await late;
  assert.equal(other.snapshot().page, null);
});

test("cursor pagination uses committed query and retains coverage from the current page", async () => {
  const calls = [];
  const c = createIntelligenceController(
    async (m, p) => {
      calls.push([m, p]);
      return p.cursor ? page("b") : page("a", "cursor");
    },
    () => {},
  );
  c.capabilities(capabilities);
  await c.search("term", "lexical");
  await c.search("changed", "lexical", true);
  assert.equal(calls.length, 1);
  await c.search("term", "lexical", true);
  assert.equal(calls[1][1].cursor, "cursor");
  assert.deepEqual(
    c.snapshot().page.items.map((i) => i.entry_id),
    ["a", "b"],
  );
  assert.ok(calls.every(([m]) => m === "search_content"));
});

test("source navigation carries version and closing or disposal fences late reads", async () => {
  const gate = deferred();
  const calls = [];
  let updates = 0;
  const c = createIntelligenceController(
    async (m, p) => {
      calls.push([m, p]);
      return gate.promise;
    },
    () => {
      updates++;
    },
  );
  c.capabilities(capabilities);
  const pending = c.content.openHit({
    entry_id: "e",
    document_id: "d",
    source_version: 9,
    locator: { start: 20 },
  });
  assert.deepEqual(calls[0], [
    "read_document",
    { entry_id: "e", id: "d", offset: 20, max_chars: 4000, if_source_version: 9 },
  ]);
  c.close();
  c.dispose();
  const before = updates;
  gate.resolve({ text: "late" });
  await pending;
  assert.equal(c.content.snapshot().document, null);
  assert.equal(updates, before);
});

test("queue execution is explicit, profile scoped and close fences its late acknowledgement", async () => {
  const gate = deferred();
  const calls = [];
  const c = createIntelligenceController(
    async (m, _p) => {
      calls.push(m);
      return m === "get_analysis_status"
        ? {
            configured_model: { model_id: "local" },
            permission_boundary: "linux_bubblewrap_required",
          }
        : m === "run_analysis_jobs"
          ? gate.promise
          : null;
    },
    () => {},
  );
  c.capabilities(["get_analysis_status", "run_analysis_jobs"]);
  await c.refresh();
  assert.ok(!calls.includes("run_analysis_jobs"));
  const pending = c.runOneAnalysis();
  assert.equal(c.snapshot().queueBusy, true);
  c.close();
  gate.resolve({ processed: true, job_id: "old", state: "succeeded" });
  await pending;
  assert.ok(!c.snapshot().queueMessage.includes("old"));
  assert.equal(c.snapshot().queueBusy, false);
});
