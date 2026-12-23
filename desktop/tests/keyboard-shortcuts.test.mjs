import test from "node:test";
import assert from "node:assert/strict";
import {
  shortcuts,
  resolveShortcut,
  adjacentMessage,
  restoredMessage,
  canMarkUnread,
} from "../src/keyboard-shortcuts.ts";

const key = (key, extra = {}) => ({
  key,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  shiftKey: false,
  isComposing: false,
  keyCode: 0,
  repeat: false,
  defaultPrevented: false,
  ...extra,
});
const ready = { ready: true, modal: false, editable: false, search: false };

test("help definitions drive dispatch, while native Enter is never doubled", () => {
  for (const item of shortcuts)
    assert.equal(resolveShortcut(key(item.key), ready), item.native ? null : item.action);
  assert.equal(resolveShortcut(key("?", { shiftKey: true }), ready), "help");
  assert.equal(resolveShortcut(key("J", { shiftKey: true }), ready), null);
});
test("typing, composing, modifiers and modals do not activate mail shortcuts", () => {
  for (const item of shortcuts) {
    for (const extra of [
      { ctrlKey: true },
      { altKey: true },
      { metaKey: true },
      { isComposing: true },
      { keyCode: 229 },
      { defaultPrevented: true },
    ]) {
      assert.equal(resolveShortcut(key(item.key, extra), ready), null);
    }
    assert.equal(resolveShortcut(key(item.key), { ...ready, editable: true }), null);
    assert.equal(resolveShortcut(key(item.key), { ...ready, modal: true }), null);
  }
  assert.equal(resolveShortcut(key("Escape"), { ...ready, editable: true, search: true }), "back");
});
test("holding a key only repeats navigation; core loss disables mail actions", () => {
  for (const item of shortcuts) {
    assert.equal(
      resolveShortcut(key(item.key, { repeat: true }), ready),
      ["next", "previous"].includes(item.action) ? item.action : null,
    );
    assert.equal(
      resolveShortcut(key(item.key), { ...ready, ready: false }),
      ["help", "back"].includes(item.action) ? item.action : null,
    );
  }
});
test("navigation clamps at loaded boundaries and empty lists have no target", () => {
  assert.equal(adjacentMessage([], null, 1), null);
  assert.equal(adjacentMessage(["a", "b"], null, 1), "a");
  assert.equal(adjacentMessage(["a", "b"], null, -1), "b");
  assert.equal(adjacentMessage(["a", "b"], "a", 1), "b");
  assert.equal(adjacentMessage(["a", "b"], "b", 1), "b");
  assert.equal(adjacentMessage(["a", "b"], "a", -1), "a");
  assert.equal(adjacentMessage(["a", "b"], "gone", 1), "a");
});
test("refresh preserves identity, removal falls to a neighbor and emptiness clears focus", () => {
  assert.equal(restoredMessage(["new", "a", "b"], "b", 1), "b");
  assert.equal(restoredMessage(["a", "c"], "b", 1), "c");
  assert.equal(restoredMessage(["a"], "b", 1), "a");
  assert.equal(restoredMessage([], "b", 1), null);
});
test("unread never toggles unread mail, another focused message, pending or uncertain intent", () => {
  const state = { seen: true, sameTarget: true, busy: false, uncertain: false };
  assert.equal(canMarkUnread(state), true);
  for (const change of [
    { seen: false },
    { sameTarget: false },
    { busy: true },
    { uncertain: true },
  ]) {
    assert.equal(canMarkUnread({ ...state, ...change }), false);
  }
});
