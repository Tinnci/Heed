import test from "node:test";
import assert from "node:assert/strict";
import { literalSearchQuery } from "../src/search-query.ts";

test("ordinary email addresses and punctuation become literal FTS phrases", () => {
  assert.equal(literalSearchQuery(" build-report@example.test "), '"build-report@example.test"');
  assert.equal(literalSearchQuery("周报\t发布计划\n本周"), '"周报" AND "发布计划" AND "本周"');
  assert.equal(literalSearchQuery("build-report failed"), '"build-report" AND "failed"');
  assert.equal(literalSearchQuery(""), "");
  assert.equal(literalSearchQuery("a\0b"), '"a" AND "b"');
});

test("quotes and FTS operators cannot turn user text into query syntax", () => {
  assert.equal(literalSearchQuery('a"b'), '"a""b"');
  assert.equal(
    literalSearchQuery("OR NOT sender:alice NEAR(a) *"),
    '"OR" AND "NOT" AND "sender:alice" AND "NEAR(a)" AND "*"',
  );
  assert.equal(literalSearchQuery('"'), '""""');
});

test("generated query observes the core UTF-8 limit including escaping and joins", () => {
  assert.equal(new TextEncoder().encode(literalSearchQuery("x".repeat(254))).length, 256);
  assert.throws(() => literalSearchQuery("x".repeat(255)), /搜索内容过长/);
  assert.throws(() => literalSearchQuery("中".repeat(85)), /搜索内容过长/);
  assert.throws(() => literalSearchQuery('"'.repeat(128)), /搜索内容过长/);
  assert.throws(() => literalSearchQuery(Array(38).fill("a").join(" ")), /搜索内容过长/);
});
