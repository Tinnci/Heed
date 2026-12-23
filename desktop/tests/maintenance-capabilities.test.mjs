import test from "node:test";
import assert from "node:assert/strict";
import { checkedCapabilities, maintenanceCapabilities } from "../src/maintenance-capabilities.ts";
import protocol from "../../shared/core-protocol.json" with { type: "json" };
const reading = ["list_messages", "get_message", "get_entry_operation", "search"];
const hello = (capabilities) => ({ protocol_version: 1, schema_version: 7, capabilities });

test("unverified core enables no maintenance action", () => {
  const view = maintenanceCapabilities([]);
  assert.equal(view.backup, false);
  assert.equal(view.exportEvents, false);
  assert.equal(view.retention, false);
});
test("old core with reading support still starts but missing maintenance stays disabled", () => {
  const view = maintenanceCapabilities(
    checkedCapabilities(hello([...reading, "export_interactions"])),
  );
  assert.equal(view.exportEvents, true);
  assert.equal(view.backup, false);
  assert.equal(view.retention, false);
  assert.match(view.message, /数据库备份、显示记录清理/);
});
test("each maintenance capability is independently required, extra methods do not enable others", () => {
  for (const [method, field] of [
    ["backup_database", "backup"],
    ["export_interactions", "exportEvents"],
    ["prune_shown_events", "retention"],
  ]) {
    const view = maintenanceCapabilities([method, "future_method"]);
    for (const key of ["backup", "exportEvents", "retention"])
      assert.equal(view[key], key === field);
  }
  const view = maintenanceCapabilities([
    "backup_database",
    "export_interactions",
    "prune_shown_events",
  ]);
  assert.equal(view.message, "");
});
test("invalid handshake or incompatible base contract is rejected", () => {
  for (const input of [
    null,
    {},
    hello(null),
    hello("list_messages"),
    hello([1]),
    hello([]),
    { ...hello(reading), protocol_version: 2 },
    { ...hello(reading), schema_version: Math.max(...protocol.supported_schema_versions) + 1 },
  ]) {
    assert.throws(() => checkedCapabilities(input));
  }
  assert.deepEqual(checkedCapabilities(hello(reading)), reading);
  assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: 8 }), reading);
  assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: 9 }), reading);
  assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: 10 }), reading);
  assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: 11 }), reading);
  assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: 12 }), reading);
  for (const version of protocol.supported_schema_versions)
    assert.deepEqual(checkedCapabilities({ ...hello(reading), schema_version: version }), reading);
});
