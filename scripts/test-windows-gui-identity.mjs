import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { once } from 'node:events';
import { connectOwnedPage, discoverPage, selectPage, ownedProcesses, validateProcesses, validateListeners, validateEndpoint, selectRelaunchedHost } from './windows_gui_identity.mjs';

const root = String.raw`C:\owned root`, profile = root + String.raw`\Heed profile 资料`;
const port = 1234, endpoint = `ws://127.0.0.1:${port}/devtools/page/unique`;
const page = { type: 'page', url: 'http://tauri.localhost/', webSocketDebuggerUrl: endpoint };
const host = { ProcessId: 10, Name: 'heed-desktop.exe', ExecutablePath: root + '\\heed-desktop.exe' };
const core = { ProcessId: 11, ParentProcessId: 10, Name: 'heed-core.exe', ExecutablePath: root + '\\heed-core.exe',
  Arguments: [root + '\\heed-core.exe', 'serve', profile + '\\heed.db', profile + '\\imap.json'] };
const webview = { ProcessId: 12, ParentProcessId: 10, Name: 'msedgewebview2.exe',
  Arguments: ['runtime\\msedgewebview2.exe', '--user-data-dir=' + profile + '\\webview\\EBWebView'] };
const listener = { LocalAddress: '127.0.0.1', LocalPort: port, OwningProcess: 12 };

test('only one exact Tauri origin and the selected page endpoint are accepted', () => {
  assert.equal(selectPage([page], port), page);
  assert.equal(selectPage([{ type: 'page', url: 'about:blank' }], port), undefined);
  assert.throws(() => selectPage([page, { ...page }], port), /exactly one/);
  for (const url of ['http://tauri.localhost.attacker.invalid/', 'http://tauri.localhost:99/',
    'http://tauri.localhost@attacker.invalid/', 'http://user@tauri.localhost/', 'https://tauri.localhost/']) {
    assert.throws(() => selectPage([{ ...page, url }], port), /origin/);
  }
});

test('wrong port, credentials, browser endpoint and external WebSockets are rejected', () => {
  assert.equal(validateEndpoint(endpoint, port), endpoint);
  for (const value of [endpoint.replace('1234', '1235'), endpoint.replace('page', 'browser'),
    endpoint.replace('127.0.0.1', 'localhost'), endpoint.replace('127.0.0.1', '0.0.0.0'),
    endpoint.replace('127.0.0.1', 'user@127.0.0.1'), endpoint + '?other', endpoint + '#other']) {
    assert.throws(() => validateEndpoint(value, port), /owned loopback endpoint/);
  }
  assert.throws(() => validateEndpoint(endpoint), /expected CDP port/);
});

test('discovery never follows an HTTP redirect to another endpoint', async t => {
  let destinationRequests = 0;
  const destination = http.createServer((req, res) => { destinationRequests++; res.end('[]'); });
  destination.listen(0, '127.0.0.1'); await once(destination, 'listening');
  const source = http.createServer((req, res) => {
    res.writeHead(302, { Location: `http://127.0.0.1:${destination.address().port}/` }); res.end();
  });
  source.listen(0, '127.0.0.1'); await once(source, 'listening');
  t.after(() => { source.closeAllConnections(); source.close(); destination.closeAllConnections(); destination.close(); });
  await assert.rejects(discoverPage(source.address().port), /fetch failed/);
  assert.equal(destinationRequests, 0);
});

test('listener evidence rejects wildcard, foreign owner, mixed binds and missing observations', () => {
  validateListeners([listener], port, 12);
  for (const listeners of [[], [null], [{ ...listener, OwningProcess: 99 }], [{ ...listener, LocalPort: 4321 }],
    [{ ...listener, LocalAddress: '0.0.0.0' }], [listener, { ...listener, LocalAddress: '::' }]]) {
    assert.throws(() => validateListeners(listeners, port, 12));
  }
});

test('native argv verifies exact core/config/WebView paths and direct child ownership', () => {
  assert.equal(validateProcesses([host, core, webview], root, profile, 10).core, core);
  const mutated = [
    { ...core, ParentProcessId: 20 },
    { ...core, ExecutablePath: root + '-other\\heed-core.exe' },
    { ...core, Arguments: [core.Arguments[0], 'serve', profile + '\\heed.db-other', core.Arguments[3]] },
    { ...core, Arguments: [...core.Arguments, '--extra'] },
  ];
  for (const candidate of mutated) assert.throws(() => validateProcesses([host, candidate, webview], root, profile, 10));
  assert.throws(() => validateProcesses([host, core, { ...webview, Arguments: [webview.Arguments[0], webview.Arguments[1] + '-other'] }], root, profile, 10));
  assert.throws(() => validateProcesses([host, core, webview, { ...webview, ProcessId: 13 }], root, profile, 10));
});

test('cleanup selects exact owned paths, never sibling directories or argument substrings', () => {
  const unrelated = [
    { ...host, ExecutablePath: root + '-other\\heed-desktop.exe' },
    { ...webview, Arguments: [webview.Arguments[0], webview.Arguments[1] + '-other'] },
    { ...webview, Arguments: ['--arbitrary=' + profile + '\\webview\\EBWebView'] },
  ];
  assert.deepEqual(ownedProcesses([host, core, webview, ...unrelated], root, profile), [host, core, webview]);
  assert.deepEqual(ownedProcesses([], root, profile), []);
  assert.deepEqual(ownedProcesses([host], root, profile), [host]);
  assert.throws(() => ownedProcesses(host, root, profile), /must be an array/);
});

test('first-run core mode is explicit and cannot accept an online core or another database', async () => {
  const offline = { ...core, Arguments: core.Arguments.slice(0, 3) };
  assert.equal(validateProcesses([host, offline, webview], root, profile, 10, false).core, offline);
  assert.throws(() => validateProcesses([host, offline, webview], root, profile, 10));
  assert.throws(() => validateProcesses([host, core, webview], root, profile, 10, false));
  assert.throws(() => validateProcesses([host, offline, webview], root, profile, 10, 'false'));
  for (const candidate of [core, { ...offline, Arguments: ['core', 'serve', 'C:\\other.db'] }]) {
    await assert.rejects(connectOwnedPage({ root, profile, desktopPid: 10, port, online: false,
      observe: () => ({ processes: [host, candidate, webview], listeners: [listener] }),
      discover: () => assert.fail('mode/path mismatch must precede discovery'), connect: () => assert.fail('must not connect') }));
  }
});

test('query failure, port takeover and invalid native paths stop before discovery or page operations', async () => {
  const snapshot = { processes: [host, core, webview], listeners: [listener] };
  const invalid = [
    () => { throw new Error('native query unavailable'); },
    () => ({ ...snapshot, listeners: [{ ...listener, OwningProcess: 999 }] }),
    () => ({ ...snapshot, listeners: [{ ...listener, LocalAddress: '0.0.0.0' }] }),
    () => ({ ...snapshot, processes: [host, { ...core, Arguments: ['core', 'serve', 'C:\\wrong.db'] }, webview] }),
    () => ({ ...snapshot, processes: [host, core, { ...webview, Arguments: ['webview', '--user-data-dir=C:\\wrong'] }] }),
  ];
  for (const observe of invalid) {
    let discovery = 0, connections = 0;
    await assert.rejects(connectOwnedPage({ root, profile, desktopPid: 10, port, observe,
      discover: () => { discovery++; return [page]; }, connect: () => { connections++; } }));
    assert.equal(discovery, 0); assert.equal(connections, 0);
  }
  for (const target of [{ ...page, url: 'http://tauri.localhost.fake/' }, { ...page, webSocketDebuggerUrl: endpoint.replace('1234', '1235') }]) {
    let connections = 0;
    await assert.rejects(connectOwnedPage({ root, profile, desktopPid: 10, port, observe: () => snapshot,
      discover: () => [target], connect: () => { connections++; } }));
    assert.equal(connections, 0);
  }
});

test('relaunch requires a new application child created after the UI request', () => {
  const previous = { ...host, Created: '2026-09-29T00:00:00.000Z' };
  const requestedAt = Date.parse('2026-09-29T00:00:01.000Z');
  const replacement = { ...host, ProcessId: 21, ParentProcessId: host.ProcessId, Created: '2026-09-29T00:00:02.000Z' };
  assert.equal(selectRelaunchedHost([previous, replacement], previous, root, requestedAt), undefined);
  assert.equal(selectRelaunchedHost([], previous, root, requestedAt), undefined);
  assert.equal(selectRelaunchedHost([replacement], previous, root, requestedAt), replacement);
  for (const candidate of [
    { ...replacement, ParentProcessId: 999 }, // A runner-created process is not a relaunch.
    { ...replacement, ProcessId: host.ProcessId },
    { ...replacement, Created: '2026-09-29T00:00:00.500Z' },
    { ...replacement, Created: 'unknown' },
  ]) assert.throws(() => selectRelaunchedHost([candidate], previous, root, requestedAt));
  assert.throws(() => selectRelaunchedHost([replacement, { ...replacement, ProcessId: 22 }], previous, root, requestedAt), /exactly one/);
});

test('native rejection is recorded before connection validation can throw', async () => {
  const observation = { processes: [host, core, webview], listeners: [{ ...listener, OwningProcess: 999 }] };
  const records = [];
  await assert.rejects(connectOwnedPage({ root, profile, desktopPid: 10, port, observe: () => observation,
    record: (stage, value) => records.push({ stage, value }),
    discover: () => assert.fail('must not discover'), connect: () => assert.fail('must not connect') }));
  assert.deepEqual(records, [{ stage: 'before_discovery', value: observation }]);
});
