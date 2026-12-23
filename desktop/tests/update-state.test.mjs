import test from "node:test";
import assert from "node:assert/strict";
import { describeUpdateStatus } from "../src/update-state.ts";

const base = {
  enabled: true,
  phase: "idle",
  current_version: "0.1.0",
  channel: "stable",
  available_version: null,
  error_code: null,
  last_checked_at: null,
  signing_configured: true,
  silent_apply_on_exit: true,
};

test("describeUpdateStatus reports disabled when signing key is missing", () => {
  assert.match(
    describeUpdateStatus({ ...base, enabled: false, phase: "disabled", signing_configured: false }),
    /未配置签名公钥/,
  );
});

test("describeUpdateStatus reports staged silent-apply copy", () => {
  assert.match(
    describeUpdateStatus({ ...base, phase: "staged", available_version: "0.2.0" }),
    /0\.2\.0.*下次安全退出后静默安装/,
  );
});

test("describeUpdateStatus reports error code without dropping current version", () => {
  assert.match(
    describeUpdateStatus({ ...base, phase: "error", error_code: "update_url_must_be_https" }),
    /update_url_must_be_https.*0\.1\.0/,
  );
});

test("describeUpdateStatus reports up_to_date and idle channels", () => {
  assert.match(describeUpdateStatus({ ...base, phase: "up_to_date" }), /0\.1\.0 · stable/);
  assert.match(describeUpdateStatus(base), /自动更新就绪/);
});
