import test from "node:test";
import assert from "node:assert/strict";
import { createAccountSetupFlow } from "../src/account-setup-flow.ts";

function deferred() {
  let resolve;
  const promise = new Promise((yes) => {
    resolve = yes;
  });
  return { promise, resolve };
}
function harness(overrides = {}) {
  const calls = [];
  const submit = createAccountSetupFlow({
    async save() {
      calls.push("save");
    },
    async restart() {
      calls.push("restart");
    },
    clearPassword() {
      calls.push("clear");
    },
    busy(value) {
      calls.push(["busy", value]);
    },
    saved() {
      calls.push("saved");
    },
    status(text) {
      calls.push(["status", text]);
    },
    saveError(error) {
      calls.push(["saveError", error]);
    },
    ...overrides,
  });
  return { calls, submit };
}

test("successful setup clears the password before restart", async () => {
  const h = harness();
  await h.submit();
  assert.deepEqual(
    h.calls.filter((call) => typeof call === "string"),
    ["save", "clear", "saved", "restart"],
  );
  assert.deepEqual(h.calls.at(-1), ["busy", false]);
});

test("relaunch failure preserves save success and retries restart only", async () => {
  let restarts = 0;
  const h = harness({
    async restart() {
      restarts++;
      throw new Error("relaunch failed");
    },
  });
  await h.submit();
  await h.submit();
  assert.equal(restarts, 2);
  assert.equal(h.calls.filter((c) => c === "save").length, 1);
  assert.equal(h.calls.filter((c) => c === "saved").length, 1);
  assert.equal(h.calls.filter((c) => Array.isArray(c) && c[0] === "saveError").length, 0);
  assert.ok(
    h.calls.some(
      (c) => Array.isArray(c) && c[0] === "status" && c[1].includes("账号已保存，但自动重启失败"),
    ),
  );
});

test("save failure clears secret, does not restart, and permits a fresh save", async () => {
  let saves = 0,
    restarts = 0;
  const h = harness({
    async save() {
      if (++saves === 1) throw new Error("vault locked");
    },
    async restart() {
      restarts++;
    },
  });
  await h.submit();
  assert.equal(restarts, 0);
  assert.equal(h.calls.includes("saved"), false);
  assert.equal(h.calls.includes("clear"), true);
  await h.submit();
  assert.equal(saves, 2);
  assert.equal(restarts, 1);
});

for (const stage of ["save", "restart"]) {
  test(`duplicate submits during ${stage} are ignored`, async () => {
    const gate = deferred();
    let attempts = 0;
    const h = harness({
      async [stage]() {
        attempts++;
        await gate.promise;
      },
    });
    const first = h.submit();
    await Promise.resolve();
    await Promise.resolve();
    await h.submit();
    assert.equal(attempts, 1);
    gate.resolve();
    await first;
    assert.equal(h.calls.filter((c) => c === "saved").length, 1);
  });
}
