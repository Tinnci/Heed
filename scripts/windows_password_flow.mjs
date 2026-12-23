// Recover a configured, cached account whose uniquely claimed credential is absent.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { fillControl } from './windows_gui_controls.mjs';
import { checkedProcess } from './windows_gui_lifecycle.mjs';

export async function exercisePasswordRecovery({ fixture, report, profile, cdp, click, capture, until, start, closeApplication, relaunchByClick }) {
  const evaluate = expression => cdp().evaluate(expression);
  const text = selector => evaluate(`document.querySelector(${JSON.stringify(selector)}).textContent`);
  const value = selector => evaluate(`document.querySelector(${JSON.stringify(selector)}).value`);
  const config = fs.readFileSync(path.join(profile, 'imap.json'));
  report.config_before_sha256 = createHash('sha256').update(config).digest('hex');
  const sameConfig = () => assert.deepEqual(fs.readFileSync(path.join(profile, 'imap.json')), config);
  const mailbox = action => {
    const result = spawnSync('python.exe', [fileURLToPath(new URL('./windows_setup_mailbox.py', import.meta.url))], {
      input: JSON.stringify({ port: fixture.port, mailbox: fixture.mailbox, action }), encoding: 'utf8', timeout: 20000,
    });
    checkedProcess(result, 'owned synthetic mailbox ' + action, 20);
    return JSON.parse(result.stdout);
  };
  const openMaintenance = async () => {
    await click('#tools-button'); await click('#export-button');
    await until(() => evaluate("document.querySelector('#export-dialog').open"), 'maintenance opens');
  };
  const backup = async () => {
    if (!await evaluate("document.querySelector('#backup-section').open")) await click('#backup-section summary');
    const previous = await value('#backup-path');
    await click('#backup-start');
    await until(async () => (await text('#backup-message')).includes('备份完成') && await value('#backup-path') !== previous, 'new backup');
    return value('#backup-path');
  };
  const search = async () => {
    await fillControl(cdp(), '#search-input', 'Fetched network body');
    await click('#search-form button');
    await until(() => evaluate("document.querySelectorAll('.message-row').length === 1 && document.querySelector('#message-list').textContent.includes('Online GUI probe')"), 'cached body search');
  };
  const openMail = async () => {
    await click('.message-row');
    await until(async () => (await text('#reader-body')).includes('Fetched network body'), 'cached body read');
  };
  const openPassword = async () => {
    await click('#tools-button'); await click('#password-button');
    await until(() => evaluate("document.querySelector('#password-dialog').open"), 'password dialog opens');
  };

  report.phase = 'offline_pending';
  await start(); // Config exists; native Credential Manager target is absent.
  assert(await evaluate("document.querySelector('#setup-pane').hidden && !document.querySelector('#workspace').hidden"));
  await until(async () => (await text('#sync-state')).includes('离线'), 'missing credential keeps cached workspace offline');
  assert(await evaluate("document.querySelector('#sync-button').disabled"));
  await search(); await openMail();
  assert.equal(mailbox('seen').seen, false);
  await click('#seen-button');
  await until(async () => (await text('#operation-state')).includes('已在本地保存'), 'offline Seen is pending');
  assert.equal(mailbox('seen').seen, false, 'offline intent must not reach the server');
  await capture('offline-pending');
  await openMaintenance();
  report.pending_backup = await backup();
  await click('#export-close');
  report.offline_pending_validated = true;
  report.completed.push('offline_pending');

  report.phase = 'password_dialog';
  await openPassword();
  await fillControl(cdp(), '#replacement-password', 'synthetic-cancelled-draft');
  await click('#password-cancel');
  await until(() => evaluate("!document.querySelector('#password-dialog').open"), 'password cancel closes');
  assert.equal(await value('#replacement-password'), '');
  sameConfig();
  await openPassword();
  assert.equal(await value('#replacement-password'), '');
  await click('#password-submit');
  assert(await evaluate("document.querySelector('#replacement-password').validity.valueMissing && document.querySelector('#password-dialog').open && !document.querySelector('#password-submit').disabled"));
  assert.equal(await text('#password-message'), '');
  assert((await text('#sync-state')).includes('离线'));
  report.password_cancel_cleared = true;
  report.empty_password_rejected = true;
  await capture('password-empty'); // No secret in this image or report.
  if (report.scenario === 'password-correction') {
    report.phase = 'wrong_password_save';
    await fillControl(cdp(), '#replacement-password', 'heed-deliberately-wrong-password');
    await relaunchByClick('#password-submit');
    sameConfig();
    report.phase = 'login_rejected';
    await until(async () => (await text('#sync-state')).includes('同步失败') &&
      await text('#sync-error') === 'imap_login_rejected', 'actual server login rejection');
    assert(await evaluate("document.querySelector('#core-recovery').hidden"), 'login failure is not core loss');
    await search(); await openMail();
    assert.equal(mailbox('seen').seen, false, 'rejected login must not submit the offline intent');
    assert(!(await text('#operation-state')).includes('服务器已确认'));
    if (!await evaluate("document.querySelector('.sync-details').open")) await click('.sync-details summary');
    const guidance = await text('#sync-guidance');
    assert(guidance.includes('服务器拒绝登录') && guidance.includes('不代表密码一定错误') && guidance.includes('更新登录密码'));
    report.login_rejection = { error_code: await text('#sync-error'), core_available: true,
      cached_search_and_read: true, remote_unread: true, guidance };
    await capture('login-rejected');
    await click('.sync-details summary');
    await openMaintenance();
    report.rejected_backup = await backup();
    await click('#export-close');
    report.completed.push('login_rejected');
    if (fixture.inject_after_rejection) throw new Error('intentional failure after rejected credential');
    await openPassword();
    assert.equal(await value('#replacement-password'), '', 'rejected credential must not prefill the form');
  }
  await fillControl(cdp(), '#replacement-password', fixture.password);
  await relaunchByClick('#password-submit');
  sameConfig();
  report.completed.push('password_dialog');
  if (fixture.inject_after_password) throw new Error('intentional failure after GUI password recovery');

  report.phase = 'recovered_online';
  await until(async () => (await text('#sync-state')).includes('上次同步成功'), 'recovered native-keyring authentication');
  assert.equal(await text('#sync-error'), '无当前错误');
  assert(!(await text('#sync-guidance')).includes('拒绝登录'));
  await openMail();
  await until(async () => (await text('#operation-state')).includes('服务器已确认'), 'original offline Seen remotely confirmed');
  assert.equal(mailbox('seen').seen, true);
  report.remote_seen_confirmed = true;
  await capture('recovered-reader');
  assert(mailbox('append').appended);
  await click('#sync-button');
  await until(() => evaluate("document.querySelectorAll('.message-row').length === 2 && document.querySelector('#message-list').textContent.includes('New arrival probe')"), 'arrival after password recovery');
  report.new_arrival = true;
  await search();
  await openMaintenance();
  report.backup = await backup();
  await click('#event-export-section summary'); await click('#export-start');
  await until(async () => (await text('#export-message')).includes('已导出'), 'recovery event export');
  report.export = await value('#export-path');
  await capture('recovered-maintenance');
  report.completed.push('recovered_online');
  report.phase = 'normal_close';
  await closeApplication();
  report.completed.push('normal_close');

  report.phase = 'reopen_online';
  await start();
  await until(async () => (await text('#sync-state')).includes('上次同步成功'), 'fresh process reads recovered credential');
  await search(); await openMail();
  await until(async () => (await text('#operation-state')).includes('服务器已确认'), 'reopened original confirmed operation');
  sameConfig();
  await capture('reopened-recovery');
  await closeApplication();
  report.normal_close_validated = report.normal_closes.length === 2 && report.normal_closes.every(c => c.exited);
  report.config_unchanged = true;
  report.password_recovery_validated = true;
  report.completed.push('reopen_online');
}
