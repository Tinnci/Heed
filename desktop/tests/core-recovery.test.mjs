import test from "node:test";
import assert from "node:assert/strict";
import { createCoreRecovery } from "../src/core-recovery.ts";

test("restart never overlaps or repeats after success", async () => {
  let finish,
    calls = 0;
  const states = [];
  const restart = createCoreRecovery({
    restart() {
      calls++;
      return new Promise((resolve) => {
        finish = resolve;
      });
    },
    status(...args) {
      states.push(args);
    },
  });
  const first = restart();
  await restart();
  assert.equal(calls, 1);
  finish();
  await first;
  await restart();
  assert.equal(calls, 1);
  assert.equal(states.at(-1)[1], true);
});
test("restart failure explains manual recovery and permits deliberate retry", async () => {
  let calls = 0;
  const states = [];
  const restart = createCoreRecovery({
    async restart() {
      calls++;
      throw new Error("OS error");
    },
    status(...args) {
      states.push(args);
    },
  });
  await restart();
  assert.match(states.at(-1)[0], /关闭并重新打开/);
  assert.equal(states.at(-1)[1], false);
  await restart();
  assert.equal(calls, 2);
});
