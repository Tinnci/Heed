import test from "node:test";
import assert from "node:assert/strict";
import {
  buildReplyAllRecipients,
  describeSentCopyStatus,
  describeSubmissionStatus,
  extractEmailAddress,
  forwardSubject,
  parseRecipients,
  quoteReplyBody,
  replySubject,
} from "../src/reply-draft.ts";

test("extractEmailAddress prefers angle-bracket address and rejects non-addresses", () => {
  assert.equal(extractEmailAddress("Alice Example <alice@example.test>"), "alice@example.test");
  assert.equal(extractEmailAddress("bob@example.test"), "bob@example.test");
  assert.equal(extractEmailAddress("No address here"), "");
});

test("replySubject prefixes Re: once", () => {
  assert.equal(replySubject("Weekly sync"), "Re: Weekly sync");
  assert.equal(replySubject("Re: Weekly sync"), "Re: Weekly sync");
  assert.equal(replySubject("RE: Weekly sync"), "RE: Weekly sync");
  assert.equal(replySubject("   "), "Re:");
});

test("parseRecipients splits comma, semicolon, and newline lists", () => {
  assert.deepEqual(parseRecipients("a@example.test, b@example.test;\nc@example.test "), [
    "a@example.test",
    "b@example.test",
    "c@example.test",
  ]);
  assert.deepEqual(parseRecipients(" , ; \n "), []);
});

test("describeSubmissionStatus forbids automatic retry on outcome_unknown and accepted", () => {
  const unknown = describeSubmissionStatus("outcome_unknown");
  assert.equal(unknown.canRetrySend, false);
  assert.equal(unknown.tone, "warn");
  assert.equal(describeSubmissionStatus("accepted").canRetrySend, false);
  assert.equal(describeSubmissionStatus("accepted").tone, "ok");
  assert.equal(describeSubmissionStatus("prepared").canRetrySend, false);
  assert.equal(describeSubmissionStatus("pre_data_failed").canRetrySend, true);
  assert.equal(describeSubmissionStatus("rejected").canRetrySend, true);
});

test("describeSentCopyStatus separates reconciliation from blind append", () => {
  assert.equal(describeSentCopyStatus("not_started").tone, "neutral");
  assert.equal(describeSentCopyStatus("outcome_unknown").tone, "warn");
  assert.equal(describeSentCopyStatus("saved").tone, "ok");
  assert.equal(describeSentCopyStatus("conflict").tone, "warn");
  assert.equal(describeSentCopyStatus("future_state").tone, "warn");
});

test("forwardSubject prefixes Fwd: once", () => {
  assert.equal(forwardSubject("DEMO-PROJECT 日报"), "Fwd: DEMO-PROJECT 日报");
  assert.equal(forwardSubject("Fwd: DEMO-PROJECT 日报"), "Fwd: DEMO-PROJECT 日报");
  assert.equal(forwardSubject("Fw: DEMO-PROJECT 日报"), "Fw: DEMO-PROJECT 日报");
  assert.equal(forwardSubject("  "), "Fwd:");
});

test("buildReplyAllRecipients deduplicates and excludes self", () => {
  const result = buildReplyAllRecipients(
    "Alice Example <alice@example.test>",
    ["Me <me@example.test>, bob@example.test"],
    ["bob@example.test; spm@example.test"],
    "me@example.test",
  );
  assert.deepEqual(result, {
    to: ["alice@example.test", "bob@example.test"],
    cc: ["spm@example.test"],
  });
});

test("quoteReplyBody quotes lines and keeps attribution", () => {
  assert.equal(
    quoteReplyBody("line 1\n\nline 2", "On 2026-12-22, Chen wrote:"),
    "On 2026-12-22, Chen wrote:\n> line 1\n>\n> line 2",
  );
});
