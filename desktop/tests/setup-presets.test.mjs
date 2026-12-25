import test from "node:test";
import assert from "node:assert/strict";
import {
  detectSetupPreset,
  findSetupPresetById,
  setupProviderPresets,
} from "../src/setup-presets.ts";

test("detectSetupPreset matches known provider domains case-insensitively", () => {
  assert.equal(detectSetupPreset("Alice@iCloud.com")?.id, "icloud");
  assert.equal(detectSetupPreset("bob@googlemail.com")?.id, "gmail");
  assert.equal(detectSetupPreset("user@foxmail.com")?.id, "qq");
  assert.equal(detectSetupPreset("name@126.com")?.id, "netease163");
  assert.equal(detectSetupPreset("team@fastmail.fm")?.id, "fastmail");
});

test("detectSetupPreset returns null for unknown domains or incomplete addresses", () => {
  assert.equal(detectSetupPreset("user@company.example"), null);
  assert.equal(detectSetupPreset("not-an-email"), null);
  assert.equal(detectSetupPreset("@gmail.com"), null);
  assert.equal(detectSetupPreset("user@"), null);
});

test("all provider presets expose valid IMAP defaults and password hints", () => {
  for (const preset of setupProviderPresets) {
    assert.equal(findSetupPresetById(preset.id).id, preset.id);
    assert.ok(preset.passwordHint.length > 0);
    assert.equal(preset.mailbox, "INBOX");
    assert.equal(preset.port, "993");
    assert.equal(preset.transport, "implicit_tls");
  }
});
