import test from "node:test";
import assert from "node:assert/strict";
import { describeSync } from "../src/sync-status.ts";
const base = {
  phase: "idle",
  last_success_at: 100,
  last_error_at: 50,
  error_code: null,
  next_attempt_at: 200,
};
const view = (status, online = true) => describeSync(status, online, (time) => `time:${time}`);

test("successful history and polling schedule are explicit, not connectivity promises", () => {
  const v = view(base);
  assert.equal(v.lastSuccess, "time:100");
  assert.equal(v.lastError, "time:50");
  assert.equal(v.error, "无当前错误");
  assert.equal(v.nextAttempt, "time:200（计划时间）");
  assert.match(v.guidance, /不代表当前网络可用/);
});
test("failed sync only promises a retry plan when a persisted plan exists", () => {
  const failed = { ...base, phase: "error", error_code: "imap_sync_failed" };
  assert.match(view(failed).summary, /已安排重试/);
  assert.equal(view(failed).error, "imap_sync_failed");
  assert.match(view({ ...failed, next_attempt_at: null }).summary, /暂无重试计划/);
});
test("offline retains history but never claims running or retrying", () => {
  for (const phase of ["running", "error", "interrupted", "idle"]) {
    const v = view({ ...base, phase }, false);
    assert.equal(v.phase, "offline");
    assert.equal(v.lastSuccess, "time:100");
    assert.equal(v.nextAttempt, "离线，未运行后台同步");
    const failed = phase === "error" || phase === "interrupted";
    assert.equal(v.errorLabel, failed ? "历史错误代码" : "错误代码");
    if (failed) assert.match(v.guidance, /仅为历史记录，不代表当前连接状态/);
  }
});
test("missing success is not fabricated and timestamp zero is valid", () => {
  assert.equal(view(null).lastSuccess, "暂无记录");
  assert.equal(view(null, false).errorLabel, "错误代码");
  assert.equal(view({ ...base, last_success_at: null }).summary, "等待首次同步成功");
  assert.equal(view({ ...base, last_success_at: 0 }).lastSuccess, "time:0");
});
test("recovered state clears error text; running and unknown are conservative", () => {
  assert.equal(view({ ...base, error_code: "old_failure" }).error, "无当前错误");
  assert.equal(view({ ...base, phase: "running" }).nextAttempt, "当前同步结束后安排");
  assert.equal(view({ ...base, phase: "future" }).summary, "同步状态未知");
  assert.equal(
    view({ ...base, phase: "future", error_code: "old_failure" }, false).errorLabel,
    "错误代码",
  );
  assert.equal(view({ ...base, phase: "interrupted" }).summary, "上次同步中断 · 等待恢复");
});

test("login refusal is distinguished without claiming the password is definitely wrong", () => {
  const failed = { ...base, phase: "error", error_code: "imap_login_rejected" };
  assert.equal(view(failed).error, "imap_login_rejected");
  assert.equal(view(failed).errorLabel, "错误代码");
  assert.equal(view(failed, false).errorLabel, "历史错误代码");
  assert.equal(view(failed, false).error, "imap_login_rejected");
  assert.match(view(failed).guidance, /服务器拒绝登录/);
  assert.match(view(failed).guidance, /不代表密码一定错误/);
  assert.match(view(failed).summary, /已安排重试/);
  for (const phase of ["running", "idle"]) {
    assert.doesNotMatch(view({ ...failed, phase }).guidance, /拒绝登录/);
    assert.equal(view({ ...failed, phase }).errorLabel, "错误代码");
  }
  assert.doesNotMatch(view(failed, false).guidance, /拒绝登录|正在重试/);
});
test("unknown, missing and prototype-named codes have a conservative meaning", () => {
  for (const error_code of ["future_error", null, "constructor", "__proto__"]) {
    assert.match(view({ ...base, phase: "error", error_code }).guidance, /无法解释此错误代码/);
    const offline = view({ ...base, phase: "error", error_code }, false);
    assert.equal(offline.errorLabel, "历史错误代码");
    assert.equal(offline.error, error_code ?? "未提供错误代码");
    assert.doesNotMatch(offline.guidance, /服务器拒绝登录|已安排重试/);
  }
  assert.match(
    view({ ...base, phase: "interrupted", error_code: "process_interrupted" }).guidance,
    /进程曾中断/,
  );
});
