// First-run/online scenario; all native process ownership stays in the shared runner.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { fillControl, pressKey } from './windows_gui_controls.mjs';
import { checkedProcess } from './windows_gui_lifecycle.mjs';

export async function exerciseSetup({ fixture, report, profile, cdp, click, capture, until, start, closeApplication, relaunchByClick }) {
  const evaluate = expression => cdp().evaluate(expression);
  const text = selector => evaluate(`document.querySelector(${JSON.stringify(selector)}).textContent`);
  const value = selector => evaluate(`document.querySelector(${JSON.stringify(selector)}).value`);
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

  report.phase = 'initial_setup';
  await start();
  assert(await evaluate("document.querySelector('#workspace').hidden && !document.querySelector('#setup-pane').hidden"));
  assert.equal(await evaluate("document.querySelectorAll('.message-row').length"), 0);
  // Select a real option with keyboard input, then fill the resulting manual port.
  await click('#setup-form [name="transport"]');
  await pressKey(cdp(), 'End'); await pressKey(cdp(), 'Enter');
  assert.equal(await value('#setup-form [name="transport"]'), 'local_plaintext');
  assert.equal(await value('#setup-form [name="port"]'), '143');
  const config = { account_id: fixture.account_id, host: '127.0.0.1', port: fixture.port,
    username: 'heed', mailbox: fixture.mailbox, transport: 'local_plaintext' };
  for (const [name, input] of Object.entries(config)) {
    if (name !== 'transport') await fillControl(cdp(), `#setup-form [name="${name}"]`, String(input));
  }
  await capture('initial-setup'); // Before any password entry.
  await fillControl(cdp(), '#setup-form [name="password"]', fixture.password);
  await relaunchByClick('#setup-submit');
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(profile, 'imap.json'), 'utf8')), config);
  assert(await evaluate("document.querySelector('#setup-pane').hidden && !document.querySelector('#workspace').hidden"));
  report.completed.push('initial_setup');
  if (fixture.inject_after_setup) throw new Error('intentional failure after GUI credential creation');
  await until(async () => (await text('#sync-state')).includes('上次同步成功'), 'keyring-authenticated sync');
  await capture('online-metadata');
  await openMaintenance();
  report.metadata_backup = await backup();
  await click('#export-close');
  assert.equal(mailbox('seen').seen, false);

  report.phase = 'online_read_seen';
  await click('.message-row');
  await until(async () => (await text('#reader-body')).includes('Fetched network body'), 'on-demand body fetch');
  assert.equal(mailbox('seen').seen, false, 'reading must not set remote Seen');
  report.reading_kept_remote_unread = true;
  await until(() => evaluate("!document.querySelector('#seen-button').disabled"), 'Seen becomes available');
  await click('#seen-button');
  await until(async () => (await text('#operation-state')).includes('服务器已确认'), 'remote Seen receipt');
  assert.equal(mailbox('seen').seen, true, 'independent server flags must confirm Seen');
  report.remote_seen_confirmed = true;
  await capture('online-reader');
  assert(mailbox('append').appended);
  await click('#sync-button');
  await until(() => evaluate("document.querySelectorAll('.message-row').length === 2 && document.querySelector('#message-list').textContent.includes('New arrival probe')"), 'new arrival sync');
  report.new_arrival = true;
  await fillControl(cdp(), '#search-input', 'Fetched network body');
  await click('#search-form button');
  await until(() => evaluate("document.querySelectorAll('.message-row').length === 1 && document.querySelector('#message-list').textContent.includes('Online GUI probe')"), 'fetched body search');
  await openMaintenance();
  report.backup = await backup();
  await click('#event-export-section summary'); await click('#export-start');
  await until(async () => (await text('#export-message')).includes('已导出'), 'event export');
  report.export = await value('#export-path');
  await capture('online-maintenance');
  report.completed.push('online_read_seen');
  report.phase = 'normal_close';
  await closeApplication();
  report.completed.push('normal_close');

  report.phase = 'reopen_online';
  await start(); // Still no HEED_IMAP_PASSWORD: another fresh native keyring read.
  await until(async () => (await text('#sync-state')).includes('上次同步成功'), 'reopened authenticated sync');
  await fillControl(cdp(), '#search-input', 'Fetched network body');
  await click('#search-form button');
  await until(() => evaluate("document.querySelectorAll('.message-row').length === 1"), 'reopened body search');
  await click('.message-row');
  await until(async () => (await text('#reader-body')).includes('Fetched network body') && (await text('#operation-state')).includes('服务器已确认'), 'reopened body and confirmed operation');
  await capture('reopened-online');
  await closeApplication();
  report.normal_close_validated = report.normal_closes.length === 2 && report.normal_closes.every(c => c.exited);
  report.completed.push('reopen_online');
  report.initial_setup_validated = true;
}
