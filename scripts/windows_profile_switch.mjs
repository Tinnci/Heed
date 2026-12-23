// Sequential A -> B -> B -> A checks on two disposable, identity-verified profiles.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { checkedProcess } from './windows_gui_lifecycle.mjs';
import { fillControl, pressKey } from './windows_gui_controls.mjs';

export function snapshotProfileData(profile) {
  const result = {};
  function visit(directory, prefix = '') {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (!prefix && entry.name === 'webview') continue; // Browser isolation is checked through actual storage/preferences.
      const name = prefix + entry.name, file = path.join(directory, entry.name);
      assert(!entry.isSymbolicLink(), 'unexpected link in synthetic profile');
      if (entry.isDirectory()) { result[name] = 'directory'; visit(file, name + '/'); }
      else result[name] = createHash('sha256').update(fs.readFileSync(file)).digest('hex');
    }
  }
  visit(profile);
  return result;
}

export async function exerciseSiblingProfile({ root, primaryProfile, siblingProfile, fixture, report,
  offlinePort, cdp, click, until, capture, closeApplication, startSibling }) {
  const state = report.two_profiles = { primary_before_sibling: snapshotProfileData(primaryProfile) };
  fs.mkdirSync(siblingProfile);
  const sibling = { ...fixture, account_id: fixture.account_id + '-sibling', uidvalidity: 71, uidnext: 18,
    entries: [{ uid: 17, internal_date: 1700000000, sender: 'sibling@example.test', subject: 'Sibling probe',
      body: 'Sibling-only cached message', flags: [] }] };
  const input = path.join(root, 'owned-sibling-fixture.json');
  fs.writeFileSync(input, JSON.stringify(sibling), { flag: 'wx' });
  const seeded = spawnSync(path.join(root, 'heed-core.exe'), ['sync-fixture', path.join(siblingProfile, 'heed.db'), input],
    { encoding: 'utf8', timeout: 30000 });
  state.seed = { returncode: seeded.status, timed_out: seeded.error?.code === 'ETIMEDOUT',
    stdout: seeded.stdout ?? '', stderr: seeded.stderr ?? '' };
  checkedProcess(seeded, 'sibling fixture core', 30);
  fs.writeFileSync(path.join(siblingProfile, 'imap.json'), JSON.stringify({ account_id: sibling.account_id,
    mailbox: 'INBOX', host: '127.0.0.1', port: offlinePort, username: sibling.account_id, transport: 'local_plaintext' }), { flag: 'wx' });

  report.phase = 'sibling_initial';
  await startSibling();
  state.initial_marker = await cdp().evaluate("localStorage.getItem('heed-windows-profile-test')");
  state.initial_preference = await cdp().evaluate("document.querySelector('#theme-select').value");
  assert.equal(state.initial_marker, null, 'primary WebView marker leaked to sibling');
  assert.equal(state.initial_preference, 'system', 'primary theme preference leaked to sibling');
  assert(await cdp().evaluate("document.querySelectorAll('.message-row').length === 1 && !document.querySelector('#message-list').textContent.includes('Package probe')"));
  await cdp().evaluate("localStorage.setItem('heed-windows-profile-test','sibling-profile')");
  await click('#tools-button');
  await click('#theme-select');
  await pressKey(cdp(), 'Home'); await pressKey(cdp(), 'ArrowDown');
  await until(() => cdp().evaluate("document.querySelector('#theme-select').value === 'light' && document.documentElement.dataset.theme === 'light'"), 'sibling light preference');
  await click('#tools-close');
  await fillControl(cdp(), '#search-input', 'restore'); await click('#search-form button');
  await until(() => cdp().evaluate("document.querySelectorAll('.message-row').length === 0"), 'primary body absent from sibling search');
  await fillControl(cdp(), '#search-input', 'Sibling-only'); await click('#search-form button');
  await until(() => cdp().evaluate("document.querySelectorAll('.message-row').length === 1"), 'sibling cached body searchable');
  await click('#message-list .message-row');
  await until(() => cdp().evaluate("document.querySelector('#reader-body')?.textContent.includes('Sibling-only cached message')"), 'sibling cached body');
  await click('#seen-button');
  await until(() => cdp().evaluate("document.querySelector('#operation-state')?.textContent.includes('已在本地保存')"), 'sibling pending Seen');
  await capture('sibling-pending');
  await click('#tools-button'); await click('#export-button');
  await click('#backup-section summary'); await click('#backup-start');
  await until(() => cdp().evaluate("document.querySelector('#backup-message')?.textContent.includes('备份完成')"), 'sibling backup');
  state.backup = await cdp().evaluate("document.querySelector('#backup-path').value");
  await click('#event-export-section summary'); await click('#export-start');
  await until(() => cdp().evaluate("document.querySelector('#export-message')?.textContent.includes('已导出')"), 'sibling event export');
  state.export = await cdp().evaluate("document.querySelector('#export-path').value");
  await capture('sibling-maintenance');
  await closeApplication();

  report.phase = 'sibling_reopen';
  await startSibling();
  state.reopened_marker = await cdp().evaluate("localStorage.getItem('heed-windows-profile-test')");
  state.reopened_preference = await cdp().evaluate("document.querySelector('#theme-select').value");
  assert.equal(state.reopened_marker, 'sibling-profile');
  assert.equal(state.reopened_preference, 'light');
  await click('#message-list .message-row');
  await until(() => cdp().evaluate("document.querySelector('#reader-body')?.textContent.includes('Sibling-only cached message') && document.querySelector('#operation-state')?.textContent.includes('已在本地保存')"), 'sibling cache and pending after reopen');
  await capture('sibling-reopened');
  await closeApplication();
  state.primary_after_sibling = snapshotProfileData(primaryProfile);
  assert.deepEqual(state.primary_after_sibling, state.primary_before_sibling, 'sibling activity changed primary data');
  state.sibling_before_primary = snapshotProfileData(siblingProfile);
}
