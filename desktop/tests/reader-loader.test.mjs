import test from "node:test";
import assert from "node:assert/strict";
import { createReaderLoader } from "../src/reader-loader.ts";

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

for (const boundary of ["get", "fetch", "refetch", "operation"]) {
  test(`old selection cannot overwrite or log after delayed ${boundary}`, async () => {
    const gate = deferred(),
      entered = deferred();
    const trace = [];
    let gets = 0;
    async function wait(stage, id) {
      if (id === "old" && stage === boundary) {
        entered.resolve();
        await gate.promise;
      }
    }
    const load = createReaderLoader(
      {
        async get(id) {
          const stage = id === "old" && gets++ > 0 ? "refetch" : "get";
          await wait(stage, id);
          return { id, body: id === "old" && stage === "get" ? null : `${id} body` };
        },
        async fetch(id) {
          await wait("fetch", id);
        },
        async operation(id) {
          await wait("operation", id);
          return id;
        },
        async record(id) {
          trace.push(["record", id]);
        },
      },
      {
        reset() {
          trace.push(["reset"]);
        },
        missing() {
          trace.push(["missing"]);
        },
        header(m) {
          trace.push(["header", m.id]);
        },
        body(m) {
          trace.push(["body", m.id]);
        },
        operation(id) {
          trace.push(["operation", id]);
        },
        error() {
          trace.push(["error"]);
        },
        eventError() {
          trace.push(["eventError"]);
        },
      },
    );
    const old = load("old", true);
    await entered.promise;
    await load("new", true);
    const completed = [...trace];
    gate.resolve();
    await old;
    assert.deepEqual(trace, completed);
    assert.deepEqual(
      trace.filter(([kind]) => kind === "record"),
      [["record", "new"]],
    );
    assert.ok(trace.some(([kind, id]) => kind === "body" && id === "new"));
  });
}

test("a stale failure does not report an error for the new message", async () => {
  const gate = deferred();
  const errors = [];
  const load = createReaderLoader(
    {
      get: (id) => (id === "old" ? gate.promise : Promise.resolve({ id, body: "cached" })),
      async fetch() {},
      async operation() {
        return null;
      },
      async record() {},
    },
    {
      reset() {},
      missing() {},
      header() {},
      body() {},
      operation() {},
      error(e) {
        errors.push(e);
      },
      eventError() {},
    },
  );
  const old = load("old", true);
  await load("new", true);
  gate.reject(new Error("old network failure"));
  await old;
  assert.deepEqual(errors, []);
});

test("offline body and log failure remain separate from reading failures", async () => {
  const trace = [];
  const load = createReaderLoader(
    {
      async get(id) {
        return { id, body: "cached body" };
      },
      async fetch() {
        assert.fail("offline fetch");
      },
      async operation() {
        return null;
      },
      async record() {
        throw new Error("log unavailable");
      },
    },
    {
      reset() {},
      missing() {
        assert.fail("missing");
      },
      header() {},
      body(m) {
        trace.push(m.body);
      },
      operation() {},
      error() {
        assert.fail("reading failed");
      },
      eventError() {
        trace.push("event warning");
      },
    },
  );
  await load("cached", false);
  assert.deepEqual(trace, ["cached body", "event warning"]);
});

test("message disappearing during fetch clears the reader without recording", async () => {
  let reads = 0;
  const trace = [];
  const load = createReaderLoader(
    {
      async get(id) {
        return reads++ === 0 ? { id, body: null } : null;
      },
      async fetch() {},
      async operation() {
        assert.fail("operation for missing message");
      },
      async record() {
        assert.fail("record for missing message");
      },
    },
    {
      reset() {},
      missing() {
        trace.push("missing");
      },
      header() {},
      body() {
        assert.fail("body for missing message");
      },
      operation() {},
      error() {
        assert.fail("error");
      },
      eventError() {},
    },
  );
  await load("removed", true);
  assert.deepEqual(trace, ["missing"]);
});

for (const boundary of ["get", "fetch", "refetch", "operation", "record"]) {
  for (const fail of [false, true])
    test(`cancel blocks continuations after ${boundary} ${fail ? "failure" : "success"}`, async () => {
      const gate = deferred(),
        entered = deferred(),
        trace = [];
      let gets = 0;
      async function step(stage) {
        trace.push(stage);
        if (stage === boundary) {
          entered.resolve();
          await gate.promise;
        }
      }
      const load = createReaderLoader(
        {
          async get(id) {
            await step(gets++ ? "refetch" : "get");
            return { id, body: gets > 1 ? "fetched" : null };
          },
          async fetch() {
            await step("fetch");
          },
          async operation() {
            await step("operation");
            return null;
          },
          async record() {
            await step("record");
          },
        },
        Object.fromEntries(
          ["reset", "missing", "header", "body", "operation", "error", "eventError"].map((name) => [
            name,
            () => trace.push("view:" + name),
          ]),
        ),
      );
      const pending = load("mail", true);
      await entered.promise;
      load.cancel();
      const before = [...trace];
      if (fail) gate.reject(new Error("late failure"));
      else gate.resolve();
      await pending;
      assert.deepEqual(trace, before);
    });
}
