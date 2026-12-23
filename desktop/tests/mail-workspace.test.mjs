import test from "node:test";
import assert from "node:assert/strict";
import { createMailWorkspace } from "../src/mail-workspace.ts";
import { createListLoader } from "../src/list-loader.ts";
import { createReaderLoader } from "../src/reader-loader.ts";

const mail = (id, fields = {}) => ({
  id,
  sender: `${id}@example.test`,
  subject: id,
  internal_date: 1,
  flags: [],
  body_cached: false,
  body: null,
  ...fields,
});
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
function harness() {
  const commits = [];
  const model = createMailWorkspace((next, previous) => {
    assert.equal(next, model.snapshot(), "whole snapshot installed before rendering");
    assert.equal(next.list.selectedId, next.reader.message?.id ?? null);
    assert.equal(next.list.selectedId, next.selected?.id ?? null);
    const row = next.list.messages.find((row) => row.id === next.list.selectedId);
    if (row) assert.equal(row, next.reader.message, "list and reader share the same summary");
    commits.push({ next, previous });
  });
  return { model, commits };
}
function list(model, items, append = false, cursor = null) {
  const request = model.request(append);
  model.listStarted(request);
  model.listLoaded({ items, next_cursor: cursor }, append, request);
}
function reader(model, api) {
  return createReaderLoader(
    {
      get: async (id) => mail(id),
      fetch: async () => {},
      operation: async () => null,
      record: async () => {},
      ...api,
    },
    {
      reset: (id) => model.readerStarted(id),
      missing: () => model.readerMissing(),
      readStarted: () => model.readerReadStarted(),
      header: (message) => model.readerHeader(message),
      body: (message) => model.readerBody(message),
      operation: () => model.readerControls({ seenDisabled: false }),
      error: () => model.readerFailed(),
      eventError() {},
    },
  );
}

test("selection actions publish consistent snapshots and preserve previously published data", () => {
  const { model, commits } = harness();
  const a = mail("A");
  list(model, [a, mail("B")]);
  model.readerStarted();
  model.readerHeader(a);
  const before = model.snapshot();
  const count = commits.length;
  model.readerBody({ ...a, body: "downloaded", body_cached: true, flags: ["\\Seen"] });
  assert.equal(commits.length, count + 1, "body is one accepted transition");
  assert.equal(before.reader.body, "正在读取正文…");
  assert.equal(before.list.messages[0].body_cached, false);
  assert.equal(model.snapshot().reader.body, "downloaded");
  assert.equal(model.snapshot().reader.seenLabel, "标为未读");
  assert.equal(model.snapshot().list.messages[0].body_cached, true);
  assert.ok(
    !("body" in model.snapshot().list.messages[0]),
    "summaries do not retain body payloads",
  );
  a.flags.push("mutated RPC array");
  a.subject = "mutated RPC object";
  assert.equal(before.reader.message.subject, "A");
  assert.deepEqual(before.reader.message.flags, []);
  assert.throws(() => {
    before.list.messages[0].flags.push("mutate snapshot");
  }, TypeError);
  assert.throws(() => {
    before.reader.message = null;
  }, TypeError);
});

test("A-B-A and delayed body use existing loader generations with observable projections", async () => {
  const { model } = harness();
  list(model, [mail("A"), mail("B")]);
  const gates = [deferred(), deferred(), deferred()];
  let gets = 0;
  const opened = [];
  const load = reader(model, {
    get: () => gates[gets++].promise,
    record: async (id) => {
      opened.push(id);
    },
  });
  const jobs = [load("A", false), load("B", false), load("A", false)];
  gates[2].resolve(mail("A", { body: "current A" }));
  await jobs[2];
  const current = model.snapshot();
  gates[1].resolve(mail("B", { body: "late B" }));
  gates[0].resolve(mail("A", { body: "old A" }));
  await Promise.all(jobs);
  assert.equal(model.snapshot(), current);
  assert.deepEqual(opened, ["A"]);
  const fetching = deferred(),
    entered = deferred();
  const fetchLoad = reader(model, {
    fetch: async () => {
      entered.resolve();
      await fetching.promise;
    },
  });
  const old = fetchLoad("B", true);
  await entered.promise;
  await fetchLoad("A", false);
  const latest = model.snapshot();
  fetching.resolve();
  await old;
  assert.equal(model.snapshot(), latest);
  assert.equal(latest.list.selectedId, "A");
});

test("stale list response cannot roll back a newer detail; later summaries preserve acquired body", async () => {
  const { model } = harness();
  const a = mail("A");
  list(model, [a]);
  model.readerHeader(a);
  const gate = deferred(),
    entered = deferred();
  const load = createListLoader({
    started: (request) => model.listStarted(request),
    read: () => {
      entered.resolve();
      return gate.promise;
    },
    apply: (page, append, request) => model.listLoaded(page, append, request),
    error: assert.fail,
  });
  const pending = load(model.request());
  await entered.promise;
  model.readerBody(mail("A", { body: "cached text", body_cached: true, flags: ["\\Seen"] }));
  gate.resolve({ items: [a], next_cursor: null });
  await pending;
  assert.equal(model.snapshot().list.messages[0].body_cached, true);
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
  list(model, [mail("A", { flags: ["\\Flagged"], body_cached: true })]);
  assert.equal(model.snapshot().reader.body, "cached text");
  assert.equal(model.snapshot().selected.body, "cached text");
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Flagged"]);
});

for (const stage of ["get", "refetch"])
  test(`late ${stage} preserves fresh summary fields and accepts its body once`, async () => {
    const { model } = harness();
    const old = mail("A", { body: stage === "get" ? "cached" : null });
    list(model, [old]);
    const gate = deferred(),
      entered = deferred();
    let gets = 0,
      fetches = 0,
      opened = 0,
      operations = 0;
    const load = reader(model, {
      get: async () => {
        if (++gets === (stage === "get" ? 1 : 2)) {
          entered.resolve();
          return gate.promise;
        }
        return old;
      },
      fetch: async () => {
        fetches++;
      },
      operation: async () => {
        operations++;
        return null;
      },
      record: async () => {
        opened++;
      },
    });
    const pending = load("A", true);
    await entered.promise;
    const fresh = mail("A", {
      flags: ["\\Seen"],
      body_cached: true,
      subject: "fresh",
      sender: "fresh@example.test",
      internal_date: 2,
    });
    list(model, [fresh]);
    gate.resolve({ ...old, body: "valid body" });
    await pending;
    const snapshot = model.snapshot();
    assert.deepEqual(snapshot.reader.message, snapshot.list.messages[0]);
    for (const key of ["flags", "body_cached", "subject", "sender", "internal_date"])
      assert.deepEqual(snapshot.selected[key], fresh[key], key);
    assert.equal(snapshot.reader.body, "valid body");
    assert.equal(snapshot.selected.body, "valid body");
    assert.equal(snapshot.reader.seenLabel, "标为未读");
    assert.equal(gets, stage === "get" ? 1 : 2);
    assert.equal(fetches, stage === "get" ? 0 : 1);
    assert.equal(opened, 1);
    assert.equal(operations, 1);
  });

test("post-fetch read starts a new observation and can update a summary accepted while fetching", async () => {
  const { model } = harness();
  list(model, [mail("A")]);
  const gate = deferred(),
    entered = deferred();
  let gets = 0;
  const latest = mail("A", {
    flags: ["\\Seen"],
    body_cached: true,
    subject: "after fetch",
    body: "",
  });
  const load = reader(model, {
    get: async () => (++gets === 1 ? mail("A") : latest),
    fetch: async () => {
      entered.resolve();
      await gate.promise;
    },
  });
  const pending = load("A", true);
  await entered.promise;
  list(model, [mail("A", { subject: "during fetch" })]);
  gate.resolve();
  await pending;
  assert.equal(model.snapshot().reader.message.subject, "after fetch");
  assert.equal(model.snapshot().reader.message.body_cached, true);
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
  assert.equal(model.snapshot().reader.body, "");
  assert.equal(gets, 2);
});

test("reusing the header reply for body cannot overwrite an intervening list summary", () => {
  const { model } = harness();
  const a = mail("A", { body: "valid body" });
  list(model, [a]);
  model.readerStarted();
  model.readerHeader(a);
  list(model, [mail("A", { flags: ["\\Seen"], subject: "new header", body_cached: true })]);
  model.readerBody(a);
  assert.equal(model.snapshot().reader.message.subject, "new header");
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
  assert.equal(model.snapshot().reader.body, "valid body");
});

test("Seen refresh observations protect summaries in both arrival orders", () => {
  const { model } = harness();
  const a = mail("A", { body: "valid body" });
  list(model, [a]);
  model.readerBody(a);
  const read = model.readRequest();
  list(model, [mail("A", { flags: ["\\Seen"], subject: "new list" })]);
  model.refreshSelected(a, read);
  assert.equal(model.snapshot().reader.message.subject, "new list");
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
  const request = model.request();
  model.listStarted(request);
  model.refreshSelected(
    mail("A", { flags: [], subject: "new detail", body: "new body" }),
    model.readRequest(),
  );
  model.listLoaded({ items: [a], next_cursor: null }, false, request);
  assert.equal(model.snapshot().reader.message.subject, "new detail");
  assert.equal(model.snapshot().reader.body, "new body");
});

test("summary and body versions are independent, including overlapping detail refreshes", () => {
  const { model } = harness();
  list(model, [mail("A")]);
  model.readerBody(mail("A"));
  const old = model.readRequest(),
    fresh = model.readRequest();
  model.refreshSelected(
    mail("A", { body: "new body", body_cached: true, subject: "new detail" }),
    fresh,
  );
  model.refreshSelected(mail("A"), old);
  assert.equal(model.snapshot().reader.body, "new body");
  assert.equal(model.snapshot().reader.message.subject, "new detail");
  const read = model.readRequest();
  list(model, [mail("A", { subject: "cache evicted", body_cached: false })]);
  model.refreshSelected(mail("A", { body: "still readable", body_cached: true }), read);
  assert.equal(model.snapshot().reader.body, "still readable");
  assert.equal(
    model.snapshot().reader.message.body_cached,
    false,
    "body payload does not roll back latest cache metadata",
  );
  model.refreshSelected(mail("A"), model.readRequest());
  assert.equal(model.snapshot().selected.body, null, "a fresh detail may report the uncached body");
});

test("unrelated summary updates do not suppress detail metadata for another message", () => {
  const { model } = harness();
  list(model, [mail("A")]);
  model.readerStarted();
  const read = model.readRequest();
  list(model, [mail("B")], true);
  model.refreshSelected(mail("A", { subject: "accepted A", flags: ["\\Seen"] }), read);
  assert.equal(model.snapshot().reader.message.subject, "accepted A");
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
});

test("search failure preserves applied results; absence does not mean deletion, explicit missing does", () => {
  const { model } = harness();
  list(model, [mail("A")], false, "page2");
  model.readerBody(mail("A", { body: "keep while searching" }));
  model.search("B");
  const request = model.request();
  model.listStarted(request);
  model.listFailed("offline", request);
  assert.equal(model.snapshot().list.query, "");
  assert.equal(model.snapshot().list.hasMore, true);
  assert.equal(model.snapshot().list.canLoadMore, false);
  assert.equal(model.snapshot().list.messages[0].id, "A");
  assert.match(model.snapshot().list.status, /失败查询：“B”/);
  list(model, []);
  assert.equal(model.snapshot().list.messages.length, 0);
  assert.equal(model.snapshot().selected.id, "A");
  assert.equal(model.snapshot().reader.body, "keep while searching");
  model.refreshSelected(null);
  assert.equal(model.snapshot().selected, null);
  assert.equal(model.snapshot().reader.message, null);
  assert.equal(model.snapshot().list.selectedId, null);
  assert.match(model.snapshot().reader.emptyTitle, /已不在/);
  assert.equal(model.snapshot().reader.seenDisabled, true);
});

test("append deduplicates membership and reader controls do not rebind list dwell", () => {
  const { model } = harness();
  list(model, [mail("A"), mail("B")], false, "page2");
  list(model, [mail("B", { subject: "updated B" }), mail("C")], true);
  assert.deepEqual(
    model.snapshot().list.messages.map((row) => row.id),
    ["A", "B", "C"],
  );
  assert.equal(model.snapshot().list.messages[1].subject, "updated B");
  model.readerBody(mail("B", { body: "" }));
  const before = model.snapshot();
  model.readerControls({ uncertain: true, operation: "pending" });
  assert.equal(model.snapshot().list, before.list);
  assert.equal(model.snapshot().reader.body, "");
  assert.equal(model.snapshot().reader.seenLabel, "重试确认已读操作");
});

for (const boundary of ["disconnect", "dispose"])
  for (const outcome of ["resolve", "reject"]) {
    test(`${boundary} freezes publications before delayed list ${outcome}; instances are isolated`, async () => {
      const { model, commits } = harness(),
        other = harness().model;
      list(model, [mail("A")]);
      model.readerBody(mail("A", { body: "kept offline" }));
      const gate = deferred(),
        entered = deferred();
      const load = createListLoader({
        started: (request) => model.listStarted(request),
        read: () => {
          entered.resolve();
          return gate.promise;
        },
        apply: (page, append, request) => model.listLoaded(page, append, request),
        error: (error, request) => model.listFailed(String(error), request),
      });
      const pending = load(model.request());
      await entered.promise;
      model[boundary]();
      const stopped = model.snapshot(),
        count = commits.length;
      if (outcome === "resolve") gate.resolve({ items: [mail("late")], next_cursor: null });
      else gate.reject(new Error("late list failure"));
      await pending;
      model.readerBody(mail("late"));
      model.readerMissing();
      model.readerStarted();
      model.readerHeader(mail("late"));
      model.readerFailed();
      model.readerControls({ seenDisabled: false });
      model.refreshSelected(mail("late"));
      model.setMailbox("late");
      model.search("late");
      model.disconnect();
      model.dispose();
      model.dispose();
      assert.equal(model.snapshot(), stopped);
      assert.equal(commits.length, count);
      assert.equal(model.query(), "");
      assert.equal(stopped.reader.body, "kept offline");
      if (boundary === "disconnect") assert.equal(stopped.reader.seenDisabled, true);
      list(other, [mail("other")]);
      other.readerBody(mail("other", { body: "independent" }));
      assert.equal(other.snapshot().reader.body, "independent");
      assert.equal(other.snapshot().list.available, true);
    });
  }

test("pending selection retains accepted metadata even if a later search removes its row", () => {
  const { model } = harness();
  const a = mail("A", { body: "valid body" });
  list(model, [a]);
  model.readerStarted("A");
  list(model, [mail("A", { subject: "fresh before search", flags: ["\\Seen"] })]);
  model.search("B");
  list(model, [mail("B")]);
  assert.equal(
    model.snapshot().selected,
    null,
    "opening state does not claim a completed selection",
  );
  model.readerHeader(a);
  model.readerBody(a);
  assert.equal(model.snapshot().reader.message.subject, "fresh before search");
  assert.deepEqual(model.snapshot().reader.message.flags, ["\\Seen"]);
  assert.equal(model.snapshot().reader.body, "valid body");
  assert.deepEqual(
    model.snapshot().list.messages.map((row) => row.id),
    ["B"],
  );
});

test("bounded body chunks join only contiguous versions and survive a flags refresh", () => {
  const { model } = harness();
  const page = (offset, end, next, version = 1) => ({
    version,
    total_chars: 6,
    offset,
    end_offset: end,
    next_offset: next,
    truncated: next !== null,
  });
  const first = mail("A", { body: "a🙂b", body_cached: true, body_page: page(0, 3, 3) });
  model.readerStarted("A");
  model.readerBody(first);
  assert.equal(model.appendBody({ ...first, body: "bad", body_page: page(3, 6, null, 2) }), false);
  assert.equal(model.appendBody({ ...first, body: "bad", body_page: page(4, 6, null) }), false);
  assert.equal(model.appendBody({ ...first, body: "cde", body_page: page(3, 6, null) }), true);
  model.refreshSelected({ ...first, flags: ["\\Seen"] });
  assert.equal(model.snapshot().reader.body, "a🙂bcde");
  assert.equal(model.snapshot().reader.bodyPage.truncated, false);
  assert.equal(model.snapshot().reader.seenLabel, "标为未读");
  model.readerStarted("B");
  model.readerBody(mail("B"));
  assert.equal(model.appendBody(first), false);
  assert.equal(model.snapshot().reader.bodyPage, undefined);
});
