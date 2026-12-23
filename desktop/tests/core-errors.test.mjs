import test from "node:test";
import assert from "node:assert/strict";
import { CoreError, coreError } from "../src/core-errors.ts";

test("Tauri rejection preserves machine recovery fields and readable existing UI text", () => {
  const error = coreError({
    message: "command conflict",
    code: "IDEMPOTENCY_CONFLICT",
    retryable: false,
    suggested_action: "Inspect existing operation.",
  });
  assert.ok(error instanceof CoreError);
  assert.equal(error.code, "IDEMPOTENCY_CONFLICT");
  assert.equal(error.retryable, false);
  assert.equal(error.suggested_action, "Inspect existing operation.");
  assert.match(String(error), /command conflict/);
});
test("legacy core strings remain readable and malformed objects cannot imply retry", () => {
  assert.equal(coreError("legacy error").message, "legacy error");
  const existing = new Error("existing");
  assert.equal(coreError(existing), existing);
  for (const input of [
    null,
    {},
    { message: "bad", retryable: true },
    { message: "bad", code: "X", retryable: "true", suggested_action: "retry" },
  ]) {
    const error = coreError(input);
    assert.ok(error instanceof Error);
    assert.equal(error.retryable, undefined);
    assert.doesNotMatch(String(error), /\[object Object\]/);
  }
});
