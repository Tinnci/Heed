import test from "node:test";
import assert from "node:assert/strict";
import { createPageLifecycle } from "../src/page-lifecycle.ts";
import { createAccountSetupFlow } from "../src/account-setup-flow.ts";
import { createPasswordFlow } from "../src/password-flow.ts";
import { createMaintenanceFlow } from "../src/maintenance-flow.ts";
import { createCoreRecovery } from "../src/core-recovery.ts";
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
};
const retentionResult = (days, dryRun) => ({
  kind: "shown",
  keep_days: days,
  before_ms: 1234,
  dry_run: dryRun,
  eligible: 3,
  deleted: dryRun ? 0 : 3,
});
function harness(stage) {
  const page = createPageLifecycle(),
    gate = deferred(),
    entered = deferred(),
    calls = [],
    states = [];
  let secret = "synthetic secret";
  async function step(name, value) {
    calls.push(name);
    if (name === stage) {
      entered.resolve();
      await gate.promise;
    }
    return value;
  }
  const password = createPasswordFlow(page, {
    save: () => step("password-save"),
    restart: () => step("password-restart"),
    clearPassword: () => {
      secret = "";
    },
    changed: (state) => states.push(["password", state]),
  });
  const setup = createAccountSetupFlow({
    active: page.alive,
    save: () => step("setup-save"),
    restart: () => step("setup-restart"),
    clearPassword: () => {
      secret = "";
    },
    busy: (value) => states.push(["setup-busy", value]),
    saved: () => states.push(["setup-saved"]),
    status: (message) => states.push(["setup-message", message]),
    saveError: () => states.push(["setup-error"]),
  });
  page.own(() => {
    secret = "";
  });
  const maintenance = createMaintenanceFlow(page, {
    allowed: () => true,
    exportEvents: () => step("export", { path: "/synthetic/export.jsonl", count: 1 }),
    backup: () => step("backup", { backup: "/synthetic/backup.db" }),
    prune: (days, dryRun) => step(dryRun ? "preview" : "apply", retentionResult(days, dryRun)),
    exportFailed: () => step("check-core"),
    changed: (state) => states.push(["maintenance", state]),
  });
  async function start() {
    if (stage.startsWith("setup")) return setup();
    if (stage.startsWith("password")) {
      password.open();
      secret = "synthetic secret";
      return password.submit();
    }
    maintenance.open();
    if (stage === "export") return maintenance.exportEvents();
    if (stage === "backup") return maintenance.backup();
    if (stage === "apply") await maintenance.prune(90);
    return maintenance.prune(90, stage === "apply");
  }
  return {
    page,
    gate,
    entered,
    calls,
    states,
    password,
    setup,
    maintenance,
    start,
    get secret() {
      return secret;
    },
    set secret(value) {
      secret = value;
    },
  };
}

for (const stage of [
  "setup-save",
  "setup-restart",
  "password-save",
  "password-restart",
  "export",
  "backup",
  "preview",
  "apply",
]) {
  for (const fail of [false, true])
    test(`page disposal blocks late ${stage} ${fail ? "failure" : "success"} and all public reentry`, async () => {
      const h = harness(stage),
        pending = h.start();
      await h.entered.promise;
      h.page.dispose();
      h.page.dispose();
      assert.equal(h.secret, "");
      const count = h.states.length,
        calls = [...h.calls];
      if (fail) h.gate.reject(new Error("late"));
      else h.gate.resolve();
      await pending;
      assert.equal(h.states.length, count);
      assert.deepEqual(h.calls, calls);
      assert.equal(h.password.open(), false);
      assert.equal(h.maintenance.open(), false);
      await h.password.submit();
      await h.setup();
      await h.maintenance.backup();
      await h.maintenance.exportEvents();
      await h.maintenance.prune(90);
      h.password.close();
      h.maintenance.close();
      h.maintenance.invalidate();
      h.page.disconnect();
      assert.equal(h.states.length, count);
      assert.deepEqual(h.calls, calls);
    });
}

for (const stage of ["password-save", "password-restart", "export", "backup", "preview", "apply"])
  for (const fail of [false, true]) {
    test(`reopened window rejects late ${stage} ${fail ? "failure" : "success"} while preserving the in-flight lock`, async () => {
      const h = harness(stage),
        pending = h.start();
      await h.entered.promise;
      const flow = stage.startsWith("password") ? h.password : h.maintenance;
      flow.close();
      const closedCount = h.states.length;
      assert.equal(flow.open(), true);
      const reopened = h.states.at(-1)[1];
      assert.equal(reopened.busy, true);
      const calls = [...h.calls];
      if (stage.startsWith("password")) {
        h.secret = "new window draft";
        await h.password.submit();
      } else {
        await h.maintenance.exportEvents();
        await h.maintenance.prune(90, true);
      }
      assert.deepEqual(h.calls, calls);
      if (fail) h.gate.reject(new Error("old window"));
      else h.gate.resolve();
      await pending;
      assert.equal(h.states.at(-1)[1].busy, false);
      if (stage.startsWith("password")) {
        assert.equal(h.secret, "new window draft");
        assert.equal(h.states.at(-1)[1].message, reopened.message);
        assert.deepEqual(h.calls, calls, "closed old save cannot start restart");
      } else {
        const state = h.states.at(-1)[1];
        assert.equal(state.exportPath, "");
        assert.equal(state.backupPath, "");
        assert.equal(state.retention.preview, null);
        await h.maintenance.prune(90, true);
        assert.deepEqual(h.calls, calls, "late preview cannot authorize apply");
      }
      assert.ok(h.states.length > closedCount);
    });
  }

test("closed maintenance receives no old UI updates until a new open explicitly projects current state", async () => {
  const h = harness("export"),
    pending = h.start();
  await h.entered.promise;
  h.maintenance.close();
  const count = h.states.length;
  h.gate.resolve();
  await pending;
  assert.equal(h.states.length, count);
  h.maintenance.open();
  assert.equal(h.states.at(-1)[1].busy, false);
  assert.equal(h.states.at(-1)[1].exportPath, "");
});

test("disconnection invalidates maintenance but leaves password and explicit restart available", async () => {
  const h = harness("preview"),
    pending = h.start();
  await h.entered.promise;
  h.page.disconnect();
  h.gate.resolve();
  await pending;
  assert.equal(h.states.at(-1)[1].retention.preview, null);
  const calls = [...h.calls];
  await h.maintenance.prune(90, true);
  await h.maintenance.backup();
  assert.deepEqual(h.calls, calls);
  h.password.open();
  await h.password.submit();
  assert.deepEqual(h.calls.slice(-2), ["password-save", "password-restart"]);
  let restarts = 0;
  await createCoreRecovery({
    active: h.page.alive,
    restart: async () => {
      restarts++;
    },
    status() {},
  })();
  assert.equal(restarts, 1);
});

test("two pages own independent flows and cleanup resources", async () => {
  const a = harness("password-save"),
    b = harness("password-save");
  let disposedA = 0,
    disposedB = 0;
  a.page.own(() => {
    disposedA++;
  });
  b.page.own(() => {
    disposedB++;
  });
  const pa = a.start(),
    pb = b.start();
  await Promise.all([a.entered.promise, b.entered.promise]);
  a.page.dispose();
  a.gate.resolve();
  b.gate.resolve();
  await Promise.all([pa, pb]);
  assert.equal(disposedA, 1);
  assert.equal(disposedB, 0);
  assert.equal(b.page.alive(), true);
  assert.deepEqual(a.calls, ["password-save"]);
  assert.deepEqual(b.calls, ["password-save", "password-restart"]);
  b.page.dispose();
  assert.equal(disposedB, 1);
});

test("all cleanup runs once, including resources registered after disposal", () => {
  const page = createPageLifecycle(),
    trace = [];
  page.own(() => {
    trace.push("throws");
    throw new Error("cleanup");
  });
  page.own(() => trace.push("next"));
  page.dispose();
  page.dispose();
  page.own(() => trace.push("late"));
  assert.deepEqual(trace, ["throws", "next", "late"]);
});

for (const fail of [false, true])
  test(`core recovery disposal ignores late ${fail ? "failure" : "success"}`, async () => {
    const page = createPageLifecycle(),
      gate = deferred(),
      states = [];
    let calls = 0;
    const run = createCoreRecovery({
      active: page.alive,
      restart: () => {
        calls++;
        return gate.promise;
      },
      status: (...state) => states.push(state),
    });
    const pending = run();
    page.dispose();
    const before = states.length;
    if (fail) gate.reject(new Error("late"));
    else gate.resolve();
    await pending;
    await run();
    assert.equal(states.length, before);
    assert.equal(calls, 1);
  });
