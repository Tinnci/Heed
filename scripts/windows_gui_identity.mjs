// Assertions shared by the native runner and its adversarial fixture tests.
import assert from 'node:assert/strict';
import path from 'node:path';

export function samePath(actual, expected) {
  return typeof actual === 'string' && path.win32.isAbsolute(actual) &&
    path.win32.normalize(actual).toLowerCase() === path.win32.normalize(expected).toLowerCase();
}

export function validateEndpoint(value, port) {
  const url = new URL(value);
  assert(Number.isInteger(port) && port > 0 && port <= 65535, 'expected CDP port required');
  assert(url.protocol === 'ws:' && url.hostname === '127.0.0.1' && url.port === String(port) &&
    !url.username && !url.password && !url.search && !url.hash &&
    /^\/devtools\/page\/[^/]+$/.test(url.pathname), 'CDP must use the owned loopback endpoint');
  return url.href;
}

export function selectPage(targets, port) {
  assert(Array.isArray(targets), 'CDP discovery must return an array');
  const pages = targets.filter(target => target.type === 'page' && target.url !== 'about:blank');
  if (!pages.length) return undefined; // WebView is still starting.
  assert.equal(pages.length, 1, 'exactly one Tauri page required');
  const target = pages[0], url = new URL(target.url);
  assert(url.origin === 'http://tauri.localhost' && !url.username && !url.password,
    'unexpected Tauri page origin');
  validateEndpoint(target.webSocketDebuggerUrl, port);
  return target;
}

export async function discoverPage(port) {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    redirect: 'error', signal: AbortSignal.timeout(2000),
  });
  assert(response.ok, 'CDP discovery failed');
  return selectPage(await response.json(), port);
}

export function ownedProcesses(processes, root, profile) {
  assert(Array.isArray(processes), 'process observations must be an array');
  return processes.filter(p => samePath(p.ExecutablePath, path.win32.join(root, 'heed-desktop.exe')) ||
    samePath(p.ExecutablePath, path.win32.join(root, 'heed-core.exe')) ||
    (p.Name === 'msedgewebview2.exe' && Array.isArray(p.Arguments) &&
      p.Arguments.some(arg => arg.startsWith('--user-data-dir=') &&
        samePath(arg.slice('--user-data-dir='.length), path.win32.join(profile, 'webview', 'EBWebView')))));
}

export function validateProcesses(processes, root, profile, desktopPid, online = true) {
  assert.equal(typeof online, 'boolean', 'explicit expected core mode required');
  const host = processes.find(p => p.ProcessId === desktopPid);
  assert(host && samePath(host.ExecutablePath, path.win32.join(root, 'heed-desktop.exe')),
    'launched desktop identity missing');
  const children = processes.filter(p => p.ParentProcessId === desktopPid);
  const cores = children.filter(p => p.Name === 'heed-core.exe');
  const browsers = children.filter(p => p.Name === 'msedgewebview2.exe' &&
    p.Arguments.some(arg => arg.startsWith('--user-data-dir=')) &&
    !p.Arguments.some(arg => arg.startsWith('--type=')));
  assert(cores.length === 1 && browsers.length === 1, 'unique direct core and WebView children required');
  const core = cores[0], webview = browsers[0];
  assert(samePath(core.ExecutablePath, path.win32.join(root, 'heed-core.exe')), 'unexpected core executable');
  assert(core.Arguments.length === (online ? 4 : 3) && core.Arguments[1] === 'serve' &&
    samePath(core.Arguments[2], path.win32.join(profile, 'heed.db')) &&
    (!online || samePath(core.Arguments[3], path.win32.join(profile, 'imap.json'))), 'core database/config arguments mismatch');
  const directoryArgs = webview.Arguments.filter(arg => arg.startsWith('--user-data-dir='));
  assert(directoryArgs.length === 1 && samePath(directoryArgs[0].slice('--user-data-dir='.length),
    path.win32.join(profile, 'webview', 'EBWebView')), 'WebView data directory mismatch');
  return { host, core, webview };
}

export function validateListeners(listeners, port, webviewPid) {
  assert(Array.isArray(listeners) && listeners.length > 0, 'CDP listener missing');
  assert(listeners.every(p => p.LocalPort === port && p.OwningProcess === webviewPid &&
    ['127.0.0.1', '::1'].includes(p.LocalAddress)), 'CDP listener is not exclusively owned loopback');
  assert(listeners.some(p => p.LocalAddress === '127.0.0.1'), 'IPv4 CDP listener required');
}

export async function connectOwnedPage({ observe, discover, connect, root, profile, desktopPid, port, online = true, record = () => {} }) {
  const before = await observe(port);
  record('before_discovery', before);
  const identity = validateProcesses(before.processes, root, profile, desktopPid, online);
  validateListeners(before.listeners, port, identity.webview.ProcessId);
  const target = selectPage(await discover(port), port);
  if (!target) return undefined;
  const after = await observe(port);
  record('before_connection', after);
  const current = validateProcesses(after.processes, root, profile, desktopPid, online);
  assert.equal(current.webview.Created, identity.webview.Created, 'WebView changed during discovery');
  assert.equal(current.webview.ProcessId, identity.webview.ProcessId, 'WebView PID changed during discovery');
  validateListeners(after.listeners, port, current.webview.ProcessId);
  const client = await connect(target.webSocketDebuggerUrl, port);
  return { client, current, target, listeners: after.listeners };
}

export function selectRelaunchedHost(processes, previous, root, requestedAt) {
  const hosts = processes.filter(p => samePath(p.ExecutablePath, path.win32.join(root, 'heed-desktop.exe')));
  if (hosts.some(p => p.ProcessId === previous.ProcessId && p.Created === previous.Created)) return undefined;
  if (!hosts.length) return undefined;
  assert.equal(hosts.length, 1, 'exactly one relaunched desktop required');
  const host = hosts[0];
  assert(host.ProcessId !== previous.ProcessId && host.ParentProcessId === previous.ProcessId,
    'replacement must be spawned by the previous desktop');
  assert(Date.parse(host.Created) >= requestedAt && Date.parse(host.Created) > Date.parse(previous.Created),
    'replacement creation must follow the UI restart request');
  return host;
}
