import test from "node:test";
import assert from "node:assert/strict";
import { createAnalysisController } from "../src/analysis-controller.ts";
const configured = {
  configured_model: { model_id: "local" },
  permission_boundary: "linux_bubblewrap_required",
  automatic_processing: false,
};
const receipt = { job_id: "j", request_id: "uuid", state: "queued" };
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((r, j) => {
    resolve = r;
    reject = j;
  });
  return { promise, resolve, reject };
};

test("no automatic generation; unavailable models and missing capabilities prevent requests", async () => {
  const calls = [];
  const c = createAnalysisController(
    async (m, _p) => {
      calls.push(m);
      return { configured_model: null };
    },
    () => false,
    () => {},
    () => "uuid",
  );
  c.setScope("e", 1, []);
  await c.request();
  await c.refreshStatus();
  assert.deepEqual(calls, []);
  const other = createAnalysisController(
    async (m) => {
      calls.push(m);
      return { configured_model: null };
    },
    () => true,
    () => {},
    () => "uuid",
  );
  other.setScope("e", 1, []);
  await other.refreshStatus();
  await other.request();
  assert.deepEqual(calls, ["get_analysis_status"]);
});

test("uncertain submission retries identical UUID, version and explicit attachment scope", async () => {
  const calls = [];
  let attempt = 0;
  const c = createAnalysisController(
    async (m, p) => {
      calls.push([m, p]);
      if (m === "get_analysis_status") return configured;
      if (++attempt === 1) throw new Error("lost response");
      return receipt;
    },
    () => true,
    () => {},
    () => "uuid",
  );
  c.setScope("e", 7, ["chosen"]);
  await c.refreshStatus();
  await c.request();
  assert.equal(c.snapshot().requestId, "uuid");
  await c.request();
  assert.deepEqual(calls[1], calls[2]);
  assert.deepEqual(calls[1][1], {
    request_id: "uuid",
    entry_id: "e",
    include_body: true,
    attachment_ids: ["chosen"],
    if_source_version: 7,
    max_chars: 24000,
    max_passages: 16,
    max_documents: 8,
  });
  assert.equal(c.snapshot().receipt.job_id, "j");
  await c.request();
  assert.equal(calls.length, 3);
});

test("selection, source changes, scope changes and disposal fence late receipts", async () => {
  for (const boundary of ["entry", "source", "scope", "dispose"]) {
    const gate = deferred();
    let updates = 0;
    const c = createAnalysisController(
      async (m) => (m === "get_analysis_status" ? configured : gate.promise),
      () => true,
      () => updates++,
      () => "uuid",
    );
    c.setScope("e", 1, []);
    await c.refreshStatus();
    const pending = c.request();
    if (boundary === "entry") c.setScope("other", 1, []);
    else if (boundary === "source") c.setScope("e", 2, []);
    else if (boundary === "scope") c.setScope("e", 1, ["a"]);
    else c.dispose();
    const before = updates;
    gate.resolve(receipt);
    await pending;
    assert.equal(c.snapshot().receipt, null, boundary);
    assert.equal(updates, before);
  }
});

test("cancellation supersedes an older task poll and preserves terminal state", async () => {
  const gate = deferred();
  const calls = [];
  const c = createAnalysisController(
    async (m, _p) => {
      calls.push(m);
      if (m === "get_analysis_status") return configured;
      if (m === "analyze_message") return receipt;
      if (m === "get_analysis_job") return gate.promise;
      return { job_id: "j", state: "cancelled", freshness: "current" };
    },
    () => true,
    () => {},
    () => "uuid",
  );
  c.setScope("e", 1, []);
  await c.refreshStatus();
  await c.request();
  const pending = c.refreshJob();
  await c.cancel();
  gate.resolve({ job_id: "j", state: "succeeded" });
  await pending;
  assert.equal(c.snapshot().job.state, "cancelled");
  assert.ok(!calls.includes("read_analysis_result"));
});

test("successful result remains explicitly partial/stale and contains original citations", async () => {
  const result = {
    job_id: "j",
    freshness: "stale",
    evidence: {
      source_version: 1,
      coverage: { selected_text_complete: false },
      passages: [{ id: "p1", document_id: "d", locator: { start: 42 } }],
    },
    output: { claims: [{ text: "claim", citations: ["p1"] }] },
  };
  const c = createAnalysisController(
    async (m) =>
      m === "get_analysis_status"
        ? configured
        : m === "analyze_message"
          ? receipt
          : m === "get_analysis_job"
            ? { state: "succeeded", freshness: "stale" }
            : result,
    () => true,
    () => {},
    () => "uuid",
  );
  c.setScope("e", 1, []);
  await c.refreshStatus();
  await c.request();
  assert.equal(c.snapshot().result, null);
  await c.refreshJob();
  assert.deepEqual(c.snapshot().result, result);
});

test("late result read cannot cross a source change", async () => {
  const gate = deferred();
  const c = createAnalysisController(
    async (m) =>
      m === "get_analysis_status"
        ? configured
        : m === "analyze_message"
          ? receipt
          : m === "get_analysis_job"
            ? { state: "succeeded" }
            : gate.promise,
    () => true,
    () => {},
    () => "uuid",
  );
  c.setScope("e", 1, []);
  await c.refreshStatus();
  await c.request();
  const pending = c.refreshJob();
  await Promise.resolve();
  c.setScope("e", 2, []);
  gate.resolve({ output: { claims: [] } });
  await pending;
  assert.equal(c.snapshot().result, null);
});
