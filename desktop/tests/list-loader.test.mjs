import test from "node:test";
import assert from "node:assert/strict";
import { createListLoader } from "../src/list-loader.ts";

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
const request = (query = "", cursor = null, append = false) => ({ query, cursor, append });
function harness() {
  const reads = [],
    applied = [],
    errors = [];
  const load = createListLoader({
    read(r) {
      const gate = deferred();
      reads.push({ ...gate, request: r });
      return gate.promise;
    },
    apply(page, append) {
      applied.push({ page, append });
    },
    error(e) {
      errors.push(e);
    },
  });
  return { load, reads, applied, errors };
}

test("new search supersedes a slow initial list", async () => {
  const h = harness();
  const old = h.load(request());
  const latest = h.load(request("new"));
  await Promise.resolve();
  h.reads[1].resolve("new results");
  await latest;
  h.reads[0].resolve("old list");
  await old;
  assert.deepEqual(h.applied, [{ page: "new results", append: false }]);
});

test("A to B to A gets a fresh request, never reuses stale A", async () => {
  const h = harness();
  const jobs = [h.load(request("A")), h.load(request("B")), h.load(request("A"))];
  await Promise.resolve();
  assert.equal(h.reads.length, 3);
  h.reads[0].resolve("old A");
  h.reads[1].resolve("B");
  h.reads[2].resolve("fresh A");
  await Promise.all(jobs);
  assert.deepEqual(h.applied, [{ page: "fresh A", append: false }]);
});

test("clearing search suppresses stale errors and restores chronological list", async () => {
  const h = harness();
  const old = h.load(request("term"));
  const latest = h.load(request());
  await Promise.resolve();
  h.reads[0].reject(new Error("obsolete search error"));
  h.reads[1].resolve("inbox");
  await Promise.all([old, latest]);
  assert.deepEqual(h.errors, []);
  assert.deepEqual(h.applied, [{ page: "inbox", append: false }]);
});

test("identical pending loads and pagination clicks share a single RPC", async () => {
  const h = harness();
  const first = h.load(request("", "page2", true));
  const repeated = h.load(request("", "page2", true));
  assert.equal(first, repeated);
  await Promise.resolve();
  assert.equal(h.reads.length, 1);
  h.reads[0].resolve("page2");
  await first;
  assert.deepEqual(h.applied, [{ page: "page2", append: true }]);
});

test("new search supersedes append without importing its page", async () => {
  const h = harness();
  const append = h.load(request("", "page2", true));
  const search = h.load(request("term"));
  await Promise.resolve();
  h.reads[0].resolve("old page");
  h.reads[1].resolve("search");
  await Promise.all([append, search]);
  assert.deepEqual(h.applied, [{ page: "search", append: false }]);
});

test("failed current request reports error and can be retried", async () => {
  const h = harness();
  const failed = h.load(request());
  await Promise.resolve();
  h.reads[0].reject("failure");
  await failed;
  const retry = h.load(request());
  await Promise.resolve();
  h.reads[1].resolve("ok");
  await retry;
  assert.deepEqual(h.errors, ["failure"]);
  assert.deepEqual(h.applied, [{ page: "ok", append: false }]);
});

test("late completion cannot release the newer request's deduplication guard", async () => {
  const h = harness();
  const old = h.load(request("old"));
  const latest = h.load(request("latest"));
  await Promise.resolve();
  h.reads[0].resolve("old");
  await old;
  assert.equal(h.load(request("latest")), latest);
  h.reads[1].resolve("latest");
  await latest;
  assert.deepEqual(h.applied, [{ page: "latest", append: false }]);
});

test("lifecycle callbacks carry immutable request identity and duplicate loads do not restart loading", async () => {
  const states = [],
    gate = deferred();
  const load = createListLoader({
    started(r) {
      states.push(["start", r.query]);
    },
    read: () => gate.promise,
    apply(page, append, r) {
      states.push(["apply", r.query, page]);
    },
    error(error, r) {
      states.push(["error", r.query]);
    },
  });
  const input = request("A");
  const first = load(input);
  input.query = "B";
  assert.equal(load(request("A")), first);
  assert.deepEqual(states, [["start", "A"]]);
  gate.resolve("result");
  await first;
  assert.deepEqual(states, [
    ["start", "A"],
    ["apply", "A", "result"],
  ]);
});
