import test from "node:test";
import assert from "node:assert/strict";
import { createMailController } from "../src/mail-controller.ts";
import { createPageLifecycle } from "../src/page-lifecycle.ts";

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
const message = (subject = "A") => ({
  id: "A",
  subject,
  sender: "synthetic@example.test",
  internal_date: 1,
  flags: [],
  body_cached: true,
  body: "cached body",
});
function harness(name = "one") {
  const page = createPageLifecycle(),
    calls = [],
    renders = [],
    services = [],
    banners = [],
    opened = [],
    timers = new Set(),
    pending = [],
    held = new Set();
  const rows = [message(name)],
    operations = new Map();
  const capabilities = ["list_messages", "get_message", "get_entry_operation", "search"];
  const profile = { account_id: name, mailbox: "INBOX", online: true };
  let stamp = 1,
    command = 0,
    ready = 0,
    startupErrors = 0;
  async function read(method, params = {}) {
    calls.push({ method, params: structuredClone(params) });
    if (held.has(method)) {
      const gate = deferred();
      pending.push({ method, params, ...gate });
      return gate.promise;
    }
    switch (method) {
      case "profile":
        return profile;
      case "hello":
        return { protocol_version: 1, schema_version: 8, capabilities };
      case "search_local":
        return {
          items: structuredClone(rows),
          page: { next_cursor: params.cursor ? null : "continued" },
        };
      case "list_messages":
        return { items: structuredClone(rows), next_cursor: null };
      case "search":
        return structuredClone(
          rows.filter((m) => m.subject.includes(params.query.replaceAll('"', ""))),
        );
      case "get_message":
        return structuredClone(rows.find((m) => m.id === params.id) ?? null);
      case "fetch_body":
        rows[0].body = "fetched";
        return null;
      case "get_entry_operation":
        return structuredClone(
          [...operations.values()].find((op) => op.entry_id === params.id) ?? null,
        );
      case "get_operation":
        return structuredClone(operations.get(params.command_id) ?? null);
      case "set_seen": {
        const op = { ...params, status: "pending", desired_seen: params.seen };
        operations.set(op.command_id, op);
        return op;
      }
      case "get_sync_status":
        return {
          phase: "idle",
          last_success_at: stamp,
          last_error_at: null,
          next_attempt_at: null,
          error_code: null,
        };
      case "sync_now":
      case "record_interaction":
        return null;
      default:
        assert.fail(method);
    }
  }
  const mail = createMailController(page, {
    profile: () => read("profile"),
    rpc: read,
    newCommandId: () => `${name}-${++command}`,
    formatDate: String,
    commit(next) {
      renders.push(next);
    },
    service(state) {
      services.push(state);
    },
    ready() {
      ready++;
    },
    startupFailed() {
      startupErrors++;
    },
    banner: (text) => banners.push(text),
    clearBanner() {},
    opened: (...args) => opened.push(args),
    every(callback, delay) {
      assert.equal(delay, 5000);
      timers.add(callback);
      return () => timers.delete(callback);
    },
  });
  async function until(check) {
    for (let n = 0; n < 100; n++) {
      if (check()) return;
      await new Promise((resolve) => setImmediate(resolve));
    }
    assert.fail("request did not enter expected boundary");
  }
  return {
    page,
    mail,
    calls,
    renders,
    services,
    banners,
    opened,
    timers,
    pending,
    held,
    rows,
    operations,
    profile,
    capabilities,
    until,
    wait: (method) => until(() => pending.some((p) => p.method === method)),
    gate: (method) => pending.find((p) => p.method === method),
    count: (method) => calls.filter((c) => c.method === method).length,
    refresh() {
      stamp++;
      for (const tick of timers) tick();
    },
    ready: () => ready,
    startupErrors: () => startupErrors,
  };
}

test("controller owns one bootstrap, poll subscription, immutable projections and explicit reads", async () => {
  const h = harness();
  const first = h.mail.start();
  assert.equal(h.mail.start(), first);
  await first;
  assert.equal(h.count("profile"), 1);
  assert.equal(h.count("hello"), 1);
  assert.equal(h.ready(), 1);
  assert.equal(h.timers.size, 1);
  assert.equal(h.count("get_message"), 0);
  assert.equal(h.count("fetch_body"), 0);
  assert.equal(h.count("set_seen"), 0);
  assert.throws(() => {
    h.mail.service().sync.summary = "mutated";
  }, TypeError);
  h.profile.online = false; // Host response object is not the controller's authority.
  await h.mail.requestSync();
  assert.equal(h.count("sync_now"), 1);
  await h.mail.open("A", true);
  assert.deepEqual(h.opened, [["A", true]]);
  assert.equal(h.count("record_interaction"), 1);
  h.page.dispose();
  h.page.dispose();
  assert.equal(h.timers.size, 0);
  const before = h.calls.length;
  await h.mail.start();
  await h.mail.search("x");
  await h.mail.loadMore();
  await h.mail.open("A");
  await h.mail.markSeen();
  await h.mail.requestSync();
  assert.equal(h.calls.length, before);
});

for (const boundary of ["dispose", "disconnect"])
  for (const stage of ["profile", "hello"])
    for (const outcome of ["resolve", "reject"]) {
      test(`${stage} ${outcome} after ${boundary} cannot initialize or start polling`, async () => {
        const h = harness();
        h.held.add(stage);
        const task = h.mail.start();
        await h.wait(stage);
        h.page[boundary]();
        const counts = [h.calls.length, h.renders.length, h.services.length, h.ready()];
        if (outcome === "reject") h.gate(stage).reject(new Error("late bootstrap"));
        else
          h.gate(stage).resolve(
            stage === "profile"
              ? h.profile
              : {
                  protocol_version: 1,
                  schema_version: 7,
                  capabilities: ["list_messages", "get_message", "get_entry_operation", "search"],
                },
          );
        await task;
        assert.deepEqual([h.calls.length, h.renders.length, h.services.length, h.ready()], counts);
        assert.equal(h.timers.size, 0);
        assert.equal(h.banners.length, 0);
        assert.equal(h.startupErrors(), 0);
      });
    }

for (const boundary of ["dispose", "disconnect"])
  for (const stage of ["get_sync_status", "sync_now"])
    for (const outcome of ["resolve", "reject"]) {
      test(`${stage} ${outcome} after ${boundary} cannot repaint or refresh mail`, async () => {
        const h = harness();
        await h.mail.start();
        h.held.add(stage);
        const task = stage === "sync_now" ? h.mail.requestSync() : (h.refresh(), undefined);
        await h.wait(stage);
        h.page[boundary]();
        const snapshot = h.mail.snapshot(),
          service = h.mail.service(),
          calls = h.calls.length,
          renders = h.renders.length;
        if (outcome === "reject") h.gate(stage).reject(new Error("late sync"));
        else
          h.gate(stage).resolve(
            stage === "sync_now" ? null : { phase: "idle", last_success_at: 99 },
          );
        await task;
        await new Promise((resolve) => setImmediate(resolve));
        h.refresh();
        assert.equal(h.mail.snapshot(), snapshot);
        assert.equal(h.mail.service(), service);
        assert.equal(h.calls.length, calls);
        assert.equal(h.renders.length, renders);
        assert.equal(h.banners.length, 0);
      });
    }

test("list microtask cannot reach even an unguarded host port after disposal", async () => {
  const h = harness();
  await h.mail.start();
  const before = h.calls.length;
  const pending = h.mail.search("new");
  h.page.dispose();
  await pending;
  assert.equal(h.calls.length, before);
});

test("controller instances isolate the same message ID, pending commands, poll locks and cleanup", async () => {
  const a = harness("left"),
    b = harness("right");
  await Promise.all([a.mail.start(), b.mail.start()]);
  await Promise.all([a.mail.open("A"), b.mail.open("A")]);
  a.held.add("get_operation");
  b.held.add("get_operation");
  const leftSeen = a.mail.markSeen(),
    rightSeen = b.mail.markSeen();
  await Promise.all([a.wait("get_operation"), b.wait("get_operation")]);
  assert.equal(a.gate("get_operation").params.command_id, "left-1");
  assert.equal(b.gate("get_operation").params.command_id, "right-1");
  const before = b.count("get_operation");
  b.refresh();
  b.refresh();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(b.count("get_operation"), before);
  a.page.dispose();
  const dead = a.mail.snapshot(),
    deadCalls = a.calls.length;
  a.gate("get_operation").resolve({ command_id: "left-1", status: "remote_confirmed" });
  b.rows[0].flags = ["\\Seen"];
  b.gate("get_operation").resolve({ command_id: "right-1", status: "remote_confirmed" });
  await Promise.all([leftSeen, rightSeen]);
  assert.equal(a.mail.snapshot(), dead);
  assert.equal(a.calls.length, deadCalls);
  assert.equal(a.timers.size, 0);
  assert.equal(b.mail.snapshot().reader.seenLabel, "标为未读");
  assert.equal(b.mail.snapshot().reader.seenDisabled, false);
  assert.equal(b.timers.size, 1);
  a.refresh();
  await b.mail.search("right");
  assert.equal(b.mail.snapshot().list.query, "right");
  assert.equal(a.mail.query(), "");
  const successor = harness("successor");
  await successor.mail.start();
  assert.equal(successor.mail.snapshot().selected, null);
  assert.equal(successor.mail.uncertain("A"), false);
  assert.equal(successor.timers.size, 1);
  b.page.dispose();
  successor.page.dispose();
});

test("body continuation carries version, coalesces duplicate requests and rejects replies after selection change", async () => {
  const h = harness();
  await h.mail.start();
  const body_page = {
    version: 3,
    total_chars: 9,
    offset: 0,
    end_offset: 3,
    next_offset: 3,
    truncated: true,
  };
  Object.assign(h.rows[0], { body: "abc", body_page });
  await h.mail.open("A");
  h.held.add("get_message");
  const loading = h.mail.loadMoreBody();
  await h.wait("get_message");
  const count = h.count("get_message");
  await h.mail.loadMoreBody();
  assert.equal(h.count("get_message"), count);
  const gate = h.gate("get_message");
  assert.deepEqual(gate.params, { id: "A", offset: 3, max_chars: 32000, if_version: 3 });
  gate.resolve({
    ...h.rows[0],
    body: "def",
    body_page: { ...body_page, offset: 3, end_offset: 6, next_offset: 6 },
  });
  await loading;
  assert.equal(h.mail.snapshot().reader.body, "abcdef");
  assert.equal(h.mail.snapshot().reader.bodyLoading, undefined);
  h.pending.length = 0;
  const late = h.mail.loadMoreBody();
  await h.wait("get_message");
  const oldGate = h.gate("get_message");
  h.held.delete("get_message");
  h.rows.push({ ...message("B"), id: "B" });
  await h.mail.open("B");
  oldGate.resolve({
    ...h.rows[0],
    body: "ghi",
    body_page: { ...body_page, offset: 6, end_offset: 9, next_offset: null, truncated: false },
  });
  await late;
  assert.equal(h.mail.snapshot().selected.id, "B");
  assert.equal(h.mail.snapshot().reader.body, "cached body");
  h.page.dispose();
});

test("new core search uses the shared local service, profile scope and continuation cursor", async () => {
  const h = harness("work");
  h.capabilities.push("search_local");
  await h.mail.start();
  assert.equal(h.count("list_messages"), 0);
  assert.equal(h.count("search"), 0);
  await h.mail.search("acceptance deadline");
  assert.deepEqual(h.calls.filter((c) => c.method === "search_local").at(-1).params, {
    query: "acceptance deadline",
    cursor: null,
    limit: 100,
    account_id: "work",
    mailbox: "INBOX",
  });
  await h.mail.loadMore();
  assert.equal(h.calls.at(-1).params.cursor, "continued");
  assert.equal(h.mail.snapshot().list.hasMore, false);
  h.page.dispose();
});
