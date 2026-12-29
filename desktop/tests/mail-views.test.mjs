import assert from "node:assert/strict";
import test from "node:test";
import { extractProjectTag, groupMessages } from "../src/mail-views.ts";

test("extractProjectTag parses bracketed and model prefixes", () => {
  assert.equal(extractProjectTag("【E6765GDL】软件开发日报_20261229"), "E6765GDL");
  assert.equal(extractProjectTag("[P6900AI] Pre1-OTA6 SW release"), "P6900AI");
  assert.equal(extractProjectTag("Re: E6761TP 降SAR软件释放"), "E6761TP");
  assert.equal(extractProjectTag("每周例会纪要"), "其他");
});

test("groupMessages groups by project_tag, sender, date, and none", () => {
  const now = 1_700_000_000;
  const messages = [
    {
      id: "1",
      sender: "Alice <alice@example.test>",
      subject: "【E6765GDL】软件开发日报",
      internal_date: now - 60,
    },
    {
      id: "2",
      sender: "Bob <bob@example.test>",
      subject: "Re: E6765GDL Pre2-OTA1",
      internal_date: now - 90_000,
    },
    {
      id: "3",
      sender: "Alice <alice@example.test>",
      subject: "【P6900AI】SW release",
      internal_date: now - 10 * 86_400,
    },
  ];

  const none = groupMessages(messages, "none", now);
  assert.equal(none.length, 1);
  assert.equal(none[0].items.length, 3);

  const byTag = groupMessages(messages, "project_tag", now);
  assert.deepEqual(
    byTag.map((g) => [g.label, g.items.length]),
    [
      ["E6765GDL", 2],
      ["P6900AI", 1],
    ],
  );

  const bySender = groupMessages(messages, "sender", now);
  assert.deepEqual(
    bySender.map((g) => [g.label, g.items.length]),
    [
      ["Alice", 2],
      ["Bob", 1],
    ],
  );

  const byDate = groupMessages(messages, "date", now);
  assert.deepEqual(
    byDate.map((g) => g.label),
    ["今天", "昨天", "更早"],
  );
});
