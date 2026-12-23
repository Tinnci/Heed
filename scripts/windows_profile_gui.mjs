// Called only by test-windows-profile-gui.py with a fresh, owned temporary root.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import net from 'node:net';
import { spawn, spawnSync } from 'node:child_process';
import { Cdp } from './windows_gui_cdp.mjs';
import { clickControl, pressKey } from './windows_gui_controls.mjs';
import { attempt, writeReport, DirectoryWatch, closeServer, checkedProcess } from './windows_gui_lifecycle.mjs';
import { fileURLToPath } from 'node:url';
import { discoverPage, ownedProcesses as selectOwned, connectOwnedPage, selectRelaunchedHost } from './windows_gui_identity.mjs';
import { exerciseSetup } from './windows_setup_flow.mjs';
import { exercisePasswordRecovery } from './windows_password_flow.mjs';
import { exerciseSiblingProfile, snapshotProfileData } from './windows_profile_switch.mjs';
import { captureEventStage, navigateWithoutOpening } from './windows_event_stages.mjs';

const [root, artifacts, scenario = 'interruption'] = process.argv.slice(2);
assert.equal(process.platform, 'win32');
assert(['interruption', 'core-relaunch', 'normal-close', 'accessibility', 'two-profiles', 'event-stages', 'initial-setup', 'password-recovery', 'password-correction'].includes(scenario));
const normalClose = ['normal-close', 'accessibility', 'two-profiles', 'event-stages'].includes(scenario);
const credentialScenario = ['initial-setup', 'password-recovery', 'password-correction'].includes(scenario);
assert(root && artifacts && fs.existsSync(path.join(root, '.owned-gui-profile')));
const primaryProfile = path.join(root, 'Heed profile 资料');
const siblingProfile = path.join(root, 'Heed sibling 资料');
const ownedProfiles = scenario === 'two-profiles' ? [primaryProfile, siblingProfile] : [primaryProfile];
let profile = primaryProfile, listSubject = 'Package probe';
const desktop = path.join(root, 'heed-desktop.exe');
const report = { passed: false, completed: [], real_account: false, credential_store_used: false,
  normal_close_validated: false, actual_relaunch_validated: false, scenario, runner_launches: 0 };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const watcher = new DirectoryWatch();
const debugPorts = new Set();
const offlineSockets = new Set();
let child, cdp, offlineServer, activeIdentity, activePort, activeDesktopPid;
let eventTargetId;
let expectedOnline = !credentialScenario;
const passwordScenario = ['password-recovery', 'password-correction'].includes(scenario);
const scenarios = passwordScenario ? ['seed', 'default_directory_watchers', 'offline_pending', 'password_dialog', ...(scenario === 'password-correction' ? ['login_rejected'] : []), 'actual_application_relaunch', 'recovered_online', 'normal_close', 'reopen_online'] : scenario === 'initial-setup' ? ['default_directory_watchers', 'initial_setup', 'actual_application_relaunch', 'online_read_seen', 'normal_close', 'reopen_online'] : ['seed', 'default_directory_watchers', 'actual_profile_startup', 'cached_read_and_search',
  'shell_theme_and_focus', 'seen_backup_export', ...(scenario === 'core-relaunch' ? ['core_loss_ui', 'actual_application_relaunch'] : normalClose ? ['normal_close'] : ['process_interruption']), 'reopen_storage_and_cache'];

function powershell(script) {
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    '[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ' + script], {
    encoding: 'utf8', timeout: 20000,
  });
  checkedProcess(result, 'native Known Folder query', 20);
  return result.stdout.trim();
}

function observe(port = 0) {
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-File',
    fileURLToPath(new URL('./windows-gui-observe.ps1', import.meta.url)),
    '-Root', root, '-DesktopPid', String(activeDesktopPid ?? 0), '-Port', String(port)], {
    encoding: 'utf8', timeout: 20000,
  });
  checkedProcess(result, 'native process/listener query', 20);
  return JSON.parse(result.stdout);
}

function ownedProcesses() {
  const processes = observe().processes;
  return processes.filter(process => ownedProfiles.some(directory => selectOwned([process], root, directory).length));
}

function stopOwned(process) {
  // Re-observe executable/arguments and creation time before targeting a PID.
  const current = ownedProcesses().find(p => p.ProcessId === process.ProcessId && p.Created === process.Created);
  if (!current) return;
  const result = spawnSync('taskkill.exe', ['/PID', String(current.ProcessId), '/T', '/F'], {
    encoding: 'utf8', timeout: 20000,
  });
  checkedProcess(result, 'owned process tree termination', 20);
}

async function until(probe, description, timeout = 20000, monitor = true) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (monitor) watcher.assertClean();
    if (await probe()) return;
    await pause(100);
  }
  throw new Error(`Timed out: ${description}`);
}

async function capture(name) {
  if (scenario === 'accessibility' && ['tools-light', 'reader-dark', 'password-empty', 'maintenance', 'reopened'].includes(name)) {
    const host = activeIdentity.host;
    const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-File',
      fileURLToPath(new URL('./windows-gui-accessibility.ps1', import.meta.url)),
      '-DesktopPid', String(host.ProcessId), '-ExpectedPath', host.ExecutablePath, '-ExpectedCreated', host.Created],
    { encoding: 'utf8', timeout: 25000 });
    fs.writeFileSync(path.join(artifacts, `uia-${name}.stdout.log`), result.stdout ?? '');
    fs.writeFileSync(path.join(artifacts, `uia-${name}.stderr.log`), result.stderr ?? '');
    checkedProcess(result, 'owned native UI Automation tree', 25);
    const tree = JSON.parse(result.stdout);
    (report.native_accessibility ??= []).push({ name, tree });
  }
  (report.ui_snapshots ??= []).push(await cdp.evaluate(`({ name: ${JSON.stringify(name)},
    viewport: { width: innerWidth, height: innerHeight, dpr: devicePixelRatio },
    document_width: document.documentElement.scrollWidth, theme: document.documentElement.dataset.theme,
    focus: document.activeElement?.id, dialogs: [...document.querySelectorAll('dialog[open]')].map(d => d.id),
    rows: document.querySelectorAll('.message-row').length,
    selected_rows: document.querySelectorAll('.message-row[aria-current="true"]').length })`));
  const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
  fs.writeFileSync(path.join(artifacts, name + '.png'), Buffer.from(data, 'base64'), { flag: 'wx' });
}

async function click(selector) {
  await clickControl(cdp, selector);
}

async function eventCheckpoint(name) {
  if (scenario !== 'event-stages') return;
  await captureEventStage({ cdp, profile, artifacts, report, identity: activeIdentity.host,
    processIndex: report.process_observations.length - 1, targetId: eventTargetId, name });
}

async function chooseTheme(theme) {
  await click('#tools-button');
  await until(() => cdp.evaluate("document.querySelector('#tools-dialog').open && document.activeElement.id === 'tools-close'"), 'tools dialog autofocus');
  await pressKey(cdp, 'Tab');
  assert.equal(await cdp.evaluate('document.activeElement.id'), 'theme-select');
  await pressKey(cdp, theme === 'dark' ? 'End' : 'Home');
  if (theme === 'light') await pressKey(cdp, 'ArrowDown');
  await until(() => cdp.evaluate(`document.documentElement.dataset.theme === '${theme}' && document.querySelector('#theme-select').value === '${theme}'`), `${theme} theme via keyboard`);
  await capture('tools-' + theme);
  await click('#tools-close');
  await until(() => cdp.evaluate("!document.querySelector('#tools-dialog').open && document.activeElement.id === 'tools-button'"), 'tools returns focus');
}

async function start() {
  const reservation = net.createServer();
  await new Promise(resolve => reservation.listen(0, '127.0.0.1', resolve));
  const port = reservation.address().port;
  debugPorts.add(port);
  await new Promise(resolve => reservation.close(resolve));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !key.toUpperCase().startsWith('HEED_') && !key.toUpperCase().startsWith('WEBVIEW2_')));
  env.HEED_PROFILE_DIR = profile;
  if (!credentialScenario) env.HEED_IMAP_PASSWORD = 'synthetic-unused-password'; // Avoid any user keyring lookup.
  env.HEED_POLL_SECONDS = '3600';
  env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = `--remote-debugging-port=${port} --remote-debugging-address=127.0.0.1`;
  child = spawn(desktop, [], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
  report.runner_launches++;
  activeDesktopPid = child.pid;
  child.on('error', error => { report.spawn_error = error.message; });
  child.stdout.on('data', () => {});
  child.stderr.on('data', () => {}); // Never log possible mail/protocol text.
  await until(() => {
    assert(!report.spawn_error && child.exitCode === null, 'desktop failed before CDP');
    return observe(port).listeners.length > 0;
  }, 'WebView listener readiness');
  await attach(port);
}

async function attach(port) {
  let connected;
  await until(async () => {
    connected = await connectOwnedPage({ observe,
      discover: async port => { const target = await discoverPage(port); return target ? [target] : []; },
      connect: Cdp.connect, root, profile, desktopPid: activeDesktopPid, port, online: expectedOnline, record: (stage, observation) => {
        (report.connection_observations ??= []).push({ stage, desktop_pid: activeDesktopPid, port, observation });
        fs.writeFileSync(path.join(artifacts, 'connection-observations.json'), JSON.stringify(report.connection_observations, null, 2));
      } });
    return !!connected;
  }, 'owned actual Tauri page');
  const { current, target, listeners } = connected;
  cdp = connected.client;
  activeIdentity = current;
  activePort = port;
  const pageOrigin = await cdp.evaluate('location.origin');
  assert.equal(pageOrigin, 'http://tauri.localhost');
  report.browser_version ??= await cdp.send('Browser.getVersion');
  const ready = credentialScenario
    ? scenario === 'initial-setup' && !expectedOnline ? "document.querySelector('#setup-pane')?.hidden === false" : "document.querySelector('#message-list')?.textContent.includes('Online GUI probe')"
    : `document.querySelector('#message-list')?.textContent.includes(${JSON.stringify(listSubject)})`;
  await until(() => cdp.evaluate(ready), expectedOnline ? 'message list' : 'initial setup');
  report.process_observations ??= [];
  report.process_observations.push({ desktop_pid: activeDesktopPid, core_pid: current.core.ProcessId,
    webview_pid: current.webview.ProcessId, selected_core_database: true, selected_webview_directory: true,
    native_processes: current, listeners, page_origin: pageOrigin, expected_online: expectedOnline,
    debugger_url: target.webSocketDebuggerUrl, profile_directory: profile });

}

async function interruptApplication() {
  // This is deliberate process-interruption recovery, not normal window close.
  // Limit taskkill to the exact process we launched and its descendants.
  cdp.close(); cdp = undefined;
  const host = ownedProcesses().find(p => p.ProcessId === activeDesktopPid);
  assert(host, 'owned desktop disappeared before interruption');
  stopOwned(host);
  await until(() => ownedProcesses().length === 0, 'interrupted desktop/core/WebView exit');
  for (const port of debugPorts) assert.equal(observe(port).listeners.length, 0, 'CDP listener survived interruption');
  report.interruptions ??= [];
  report.interruptions.push({ desktop_pid: activeDesktopPid, no_owned_processes: true, no_debug_listeners: true });
  child = undefined;
  activeDesktopPid = undefined;
}

async function closeApplication() {
  const host = ownedProcesses().find(p => p.ProcessId === activeDesktopPid && p.Created === activeIdentity.host.Created);
  assert(host, 'owned desktop disappeared before normal close');
  report.normal_closes ??= [];
  const closure = { desktop_pid: activeDesktopPid, before: host, exited: false };
  report.normal_closes.push(closure);
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-File',
    fileURLToPath(new URL('./windows-gui-close.ps1', import.meta.url)),
    '-DesktopPid', String(host.ProcessId), '-ExpectedPath', host.ExecutablePath,
    '-ExpectedCreated', host.Created], { encoding: 'utf8', timeout: 20000 });
  closure.request_stdout = result.stdout;
  closure.request_stderr = result.stderr;
  checkedProcess(result, 'owned window normal close', 20);
  closure.request = JSON.parse(result.stdout);
  assert.equal(closure.request.requested, true);
  assert.equal(closure.request.forced, false);
  cdp.close(); cdp = undefined;
  await until(() => {
    closure.remaining = ownedProcesses();
    return closure.remaining.length === 0;
  }, 'normal desktop/core/WebView exit', 20000);
  closure.listeners = [...debugPorts].map(port => ({ port, listeners: observe(port).listeners }));
  assert(closure.listeners.every(item => item.listeners.length === 0), 'CDP listener survived normal close');
  closure.exited = true;
  child = undefined;
  activeDesktopPid = undefined;
}

async function relaunchAfterCoreLoss() {
  const previous = activeIdentity;
  await click('#export-close');
  report.phase = 'core_loss';
  stopOwned(previous.core);
  await until(() => !ownedProcesses().some(p => p.ProcessId === previous.core.ProcessId && p.Created === previous.core.Created), 'original core exit');
  await until(() => cdp.evaluate("!document.querySelector('#core-recovery').hidden"), 'core recovery UI');
  assert(await cdp.evaluate("document.querySelector('#reader-body').textContent.includes('Cached package restore body')"), 'core loss must preserve displayed body');
  assert(await cdp.evaluate("['#seen-button','#sync-button','#search-input','#search-form button'].every(s => document.querySelector(s).disabled)"), 'mail actions must be disabled during core loss');
  await capture('core-lost');
  report.completed.push('core_loss_ui');
  await relaunchByClick('#core-restart');
}

async function relaunchByClick(selector) {
  const previous = activeIdentity;
  report.phase = 'application_relaunch';
  const requestedAt = Date.now();
  report.relaunch_request = { requested_at: new Date(requestedAt).toISOString(), previous,
    ui_selector: selector, runner_launches: report.runner_launches };
  // One real button click. A disconnect during its reply is uncertain; observe
  // the native result without retrying the click or spawning a replacement.
  try { await click(selector); }
  catch (error) { report.relaunch_request.input_reply_error = error.message; }
  cdp.close(); cdp = undefined;
  let replacement;
  await until(() => {
    const observed = observe(activePort);
    (report.relaunch_observations ??= []).push(observed);
    replacement = selectRelaunchedHost(observed.processes, previous.host, root, requestedAt);
    return !!replacement && observed.listeners.length > 0;
  }, 'application-created replacement desktop', 30000);
  activeDesktopPid = replacement.ProcessId;
  expectedOnline = true;
  await attach(activePort);
  assert.equal(activeIdentity.host.Created, replacement.Created);
  assert.notEqual(activeIdentity.core.ProcessId, previous.core.ProcessId);
  assert.equal(report.runner_launches, 1, 'runner must not launch a replacement desktop');
  assert(await cdp.evaluate("document.querySelector('#core-recovery').hidden && !document.querySelector('#search-input').disabled"), 'new core must restore mail controls');
  (report.relaunches ??= []).push({ ...report.relaunch_request, replacement: activeIdentity });
  report.actual_relaunch_validated = true;
  report.completed.push('actual_application_relaunch');
}

try {
  const fixture = JSON.parse(fs.readFileSync(0, 'utf8'));
  if (scenario !== 'initial-setup') {
    report.phase = 'seed';
    const fixturePath = path.join(root, 'owned-gui-fixture.json');
    const seed = passwordScenario
      ? Object.fromEntries(['account_id', 'mailbox', 'uidvalidity', 'uidnext', 'complete', 'entries'].map(key => [key, fixture[key]]))
      : fixture;
    fs.writeFileSync(fixturePath, JSON.stringify(seed), { flag: 'wx' });
    const seeded = spawnSync(path.join(root, 'heed-core.exe'), ['sync-fixture', path.join(profile, 'heed.db'), fixturePath], {
      encoding: 'utf8', timeout: 30000,
    });
    fs.writeFileSync(path.join(artifacts, 'seed.stdout.log'), seeded.stdout ?? '', { flag: 'wx' });
    fs.writeFileSync(path.join(artifacts, 'seed.stderr.log'), seeded.stderr ?? '', { flag: 'wx' });
    report.seed_subprocess = { returncode: seeded.status, timed_out: seeded.error?.code === 'ETIMEDOUT', timeout_seconds: 30 };
    checkedProcess(seeded, 'fixture core', 30);
    report.completed.push('seed');
  }
  const locations = JSON.parse(powershell("@([Environment]::GetFolderPath('ApplicationData'),[Environment]::GetFolderPath('LocalApplicationData')) | ConvertTo-Json -Compress"));
  report.phase = 'default_directory_watchers';
  // ReadDirectoryChangesW notifications only: never enumerate/read default files.
  watcher.start(locations.map(location => path.join(location, 'dev.heed.mail')));
  report.completed.push('default_directory_watchers');
  if (credentialScenario) {
    assert(!fs.existsSync(path.join(profile, 'imap.json')), 'credential scenario must not inherit a config');
    assert.equal(fs.readFileSync(path.join(root, 'owned-target'), 'utf8'), fixture.account_id);
    report.credential_store_used = true; // Only the uniquely claimed synthetic target.
    if (scenario === 'initial-setup') assert(!fs.existsSync(path.join(profile, 'heed.db')), 'first run must have no seeded database');
    else fs.writeFileSync(path.join(profile, 'imap.json'), JSON.stringify({ account_id: fixture.account_id,
      host: '127.0.0.1', port: fixture.port, username: 'heed', mailbox: fixture.mailbox, transport: 'local_plaintext' }), { flag: 'wx' });
    const exercise = scenario === 'initial-setup' ? exerciseSetup : exercisePasswordRecovery;
    await exercise({ fixture, report, profile, cdp: () => cdp, click, capture, until, start, closeApplication, relaunchByClick });
  } else {
    offlineServer = net.createServer(socket => {
      offlineSockets.add(socket);
      socket.on('close', () => offlineSockets.delete(socket));
      socket.on('error', () => {});
      socket.end('* BYE synthetic offline test\r\n');
    });
    await new Promise(resolve => offlineServer.listen(0, '127.0.0.1', resolve));
    fs.writeFileSync(path.join(profile, 'imap.json'), JSON.stringify({ account_id: fixture.account_id, mailbox: 'INBOX',
      host: '127.0.0.1', port: offlineServer.address().port, username: fixture.account_id, transport: 'local_plaintext' }), { flag: 'wx' });
    report.phase = 'startup';
    await start();
    report.completed.push('actual_profile_startup');
    report.phase = 'cached_read_and_search';
    await cdp.evaluate("localStorage.setItem('heed-windows-profile-test','selected-profile')");
    if (scenario === 'event-stages') {
      eventTargetId = await cdp.evaluate("document.querySelector('.message-row').dataset.messageId");
      await click('#search-input');
      await eventCheckpoint('before-navigation');
      report.event_navigation = await navigateWithoutOpening({ cdp, click, pressKey, targetId: eventTargetId });
      await eventCheckpoint('after-navigation');
      await pressKey(cdp, 'Enter');
      await until(() => cdp.evaluate("document.activeElement.id === 'reader-body'"), 'CDP Enter opens and focuses reader');
    } else await click('#message-list .message-row');
    await until(() => cdp.evaluate("document.querySelector('#reader-body')?.textContent.includes('Cached package restore body')"), 'cached body');
    await eventCheckpoint('after-first-open');
    report.phase = 'shell_theme_and_focus';
    await assert.rejects(click('#export-button'), /control unavailable/, 'closed tools must not accept a hidden maintenance click');
    await chooseTheme('light');
    await capture('reader-light');
    await chooseTheme('dark');
    await capture('reader-dark');
    await click('#reader-details-trigger');
    assert.equal(await cdp.evaluate("document.querySelector('#reader-full-subject').textContent"), 'Package probe');
    await pressKey(cdp, 'Escape');
    assert(await cdp.evaluate("!document.querySelector('.reader-details').open && document.activeElement.id === 'reader-details-trigger'"), 'reader details closes and returns focus');
    assert(await cdp.evaluate("document.querySelectorAll('.message-row[aria-current=\"true\"]').length === 1 && document.querySelector('.message-row[aria-current=\"true\"]').textContent.includes('Package probe')"), 'theme and details preserve list selection');
    report.completed.push('shell_theme_and_focus');
    report.phase = 'cached_read_and_search';
    await click('#search-input');
    await cdp.send('Input.insertText', { text: 'restore' });
    if (scenario === 'event-stages') await pressKey(cdp, 'Enter');
    else await click('#search-form button');
    await until(() => cdp.evaluate("document.querySelectorAll('.message-row').length===1 && document.querySelector('#message-list')?.textContent.includes('Package probe')"), 'body search excludes other cached message');
    await capture('search');
    if (scenario === 'accessibility') {
      await click('#tools-button'); await click('#password-button');
      await until(() => cdp.evaluate("document.querySelector('#password-dialog').open"), 'empty password dialog');
      await capture('password-empty');
      await click('#password-cancel');
    }
    report.completed.push('cached_read_and_search');
    report.phase = 'seen_backup_export';
    await click('#seen-button');
    await until(() => cdp.evaluate("document.querySelector('#operation-state')?.textContent.includes('已在本地保存')"), 'local pending Seen');
    await click('#tools-button');
    await click('#export-button');
    await until(() => cdp.evaluate("!document.querySelector('#tools-dialog').open && document.querySelector('#export-dialog').open"), 'tools to maintenance hand-off');
    await click('#backup-section summary');
    await click('#backup-start');
    await until(() => cdp.evaluate("document.querySelector('#backup-message')?.textContent.includes('备份完成')"), 'GUI backup');
    report.backup = await cdp.evaluate("document.querySelector('#backup-path').value");
    await click('#event-export-section summary');
    await click('#export-start');
    await until(() => cdp.evaluate("document.querySelector('#export-message')?.textContent.includes('已导出')"), 'GUI event export');
    report.export = await cdp.evaluate("document.querySelector('#export-path').value");
    await capture('maintenance');
    await click('#export-close');
    await until(() => cdp.evaluate("!document.querySelector('#export-dialog').open && document.activeElement.id === 'tools-button'"), 'maintenance returns focus to tools');
    await eventCheckpoint('after-maintenance');
    // Keep the existing recovery helper's close step and the normal-close scenario
    // coverage of an open business dialog.
    await click('#tools-button');
    await click('#export-button');
    report.completed.push('seen_backup_export');
    // Chromium batches localStorage disk writes. This observes an already settled
    // preference across interruption, not durability of a just-issued JS write.
    report.webview_storage_settle_ms = 6000;
    await pause(report.webview_storage_settle_ms);
    if (scenario === 'core-relaunch') {
      await relaunchAfterCoreLoss();
    } else {
      report.phase = normalClose ? 'normal_close' : 'process_interruption';
      if (normalClose) await closeApplication();
      else await interruptApplication();
      report.completed.push(report.phase);
      if (scenario === 'two-profiles') {
        await exerciseSiblingProfile({ root, primaryProfile, siblingProfile, fixture, report,
          offlinePort: offlineServer.address().port, cdp: () => cdp, click, until, capture, closeApplication,
          startSibling: async () => { profile = siblingProfile; listSubject = 'Sibling probe'; await start(); } });
        profile = primaryProfile; listSubject = 'Package probe';
      }
      report.phase = 'startup';
      await start();
    }

    assert.equal(await cdp.evaluate("localStorage.getItem('heed-windows-profile-test')"), 'selected-profile');
    assert.equal(await cdp.evaluate('document.documentElement.dataset.theme'), 'dark');
    assert.equal(await cdp.evaluate("document.querySelector('#theme-select').value"), 'dark');
    report.theme_after_reopen = 'dark';
    await eventCheckpoint('before-reopen-open');
    await click('#message-list .message-row');
    await until(() => cdp.evaluate("document.querySelector('#reader-body')?.textContent.includes('Cached package restore body')"), 'reopened cached body');
    await until(() => cdp.evaluate("document.querySelector('#operation-state')?.textContent.includes('已在本地保存')"), 'reopened pending Seen');
    await eventCheckpoint('after-reopen-open');
    if (scenario === 'event-stages') report.completed.push('event_stages');
    await capture('reopened');
    report.phase = normalClose ? 'normal_close' : 'process_interruption';
    if (normalClose) {
      await closeApplication();
      report.normal_close_validated = report.normal_closes.length === (scenario === 'two-profiles' ? 4 : 2) && report.normal_closes.every(item => item.exited);
    } else await interruptApplication();
    report.completed.push('reopen_storage_and_cache');
    if (scenario === 'two-profiles') {
      report.two_profiles.sibling_after_primary = snapshotProfileData(siblingProfile);
      assert.deepEqual(report.two_profiles.sibling_after_primary, report.two_profiles.sibling_before_primary,
        'returning to the primary profile changed sibling data');
      report.two_profiles.primary_marker_restored = true;
      report.completed.push('two_profile_isolation');
    }
  }
  watcher.assertClean();
  report.passed = true;
  report.phase = 'complete';
} catch (error) {
  report.error = error.message;
  await attempt(report, report.phase, () => { throw error; });
  await attempt(report, 'failure_snapshot', () => fs.writeFileSync(path.join(artifacts, 'failure-details.json'), JSON.stringify(report, null, 2), { flag: 'wx' }));
  if (cdp) await attempt(report, 'failure_screenshot', () => capture('failure'));
} finally {
  await attempt(report, 'cdp_close', () => cdp?.close());
  // Only exact owned paths/arguments qualify; never kill by image name or substring.
  await attempt(report, 'process_cleanup', async () => {
    for (const process of ownedProcesses()) await attempt(report, 'terminate_owned_process', () => stopOwned(process));
    await until(() => ownedProcesses().length === 0, 'owned process cleanup', 10000, false);
    report.no_owned_processes = true;
  });
  await attempt(report, 'listener_cleanup_check', () => {
    report.final_listeners = [];
    for (const port of debugPorts) {
      const listeners = observe(port).listeners;
      report.final_listeners.push({ port, listeners });
      assert.equal(listeners.length, 0, 'CDP listener survived cleanup');
    }
    report.no_debug_listeners = true;
  });
  await attempt(report, 'loopback_cleanup', () => closeServer(offlineServer, offlineSockets));
  await pause(300);
  report.default_change_notifications = watcher.notifications;
  report.default_watcher_error = watcher.error?.message ?? null;
  await attempt(report, 'default_directory_check', () => watcher.assertClean());
  await attempt(report, 'watcher_close', () => watcher.close());
  report.not_run = scenarios.filter(name => !report.completed.includes(name));
  writeReport(report, path.join(artifacts, 'gui-report.json'));
  // All waits above are bounded; a broken socket close must not keep Node alive.
  process.stdout.write(JSON.stringify(report) + '\n', () => process.exit(report.passed ? 0 : 1));
}
