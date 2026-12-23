import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { EventEmitter } from 'node:events';
import { attempt, writeReport, DirectoryWatch, closeServer } from './windows_gui_lifecycle.mjs';

test('secondary screenshot and cleanup failures preserve the primary failure and final JSON', async () => {
  const report = { passed: false, failures: [{ phase: 'cdp', error: 'primary' }] };
  await attempt(report, 'screenshot', () => { throw new Error('screenshot unavailable'); });
  await attempt(report, 'cleanup_query', () => { throw new Error('query unavailable'); });
  let written;
  assert(writeReport(report, 'unused', (name, data) => { written = data; }));
  assert.deepEqual(JSON.parse(written).failures.map(e => e.phase), ['cdp', 'screenshot', 'cleanup_query']);
});

test('unwritable final report emits explicit stderr and cannot report success', () => {
  const report = { passed: true }; let stderr = '';
  assert.equal(writeReport(report, 'unused', () => { throw new Error('disk full'); }, text => { stderr += text; }), false);
  assert.equal(report.passed, false); assert.match(stderr, /could not be written: disk full/);
});

test('a missing second synthetic watcher stops startup and closes the first handle', () => {
  const handle = new EventEmitter(); let calls = 0, closed = false, started = false;
  handle.close = () => { closed = true; };
  const watcher = new DirectoryWatch(() => { if (++calls === 2) throw new Error('missing directory'); return handle; });
  assert.throws(() => { watcher.start(['synthetic-a', 'synthetic-b']); started = true; }, /missing directory/);
  watcher.close(); assert.equal(started, false); assert.equal(closed, true);
});

test('asynchronous watcher errors fail the scenario', () => {
  const handle = new EventEmitter(); handle.close = () => {};
  const watcher = new DirectoryWatch(() => handle); watcher.start(['synthetic']);
  handle.emit('error', new Error('watch lost'));
  assert.throws(() => watcher.assertClean(), /watcher failed/); watcher.close();
});

test('a real synthetic directory change is observed and rejected', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'heed-watcher-test-'));
  const watcher = new DirectoryWatch();
  t.after(() => { watcher.close(); fs.rmSync(root, { recursive: true }); });
  watcher.start([root]); fs.writeFileSync(path.join(root, 'synthetic.txt'), 'synthetic');
  const deadline = Date.now() + 3000;
  while (!watcher.notifications && Date.now() < deadline) await new Promise(resolve => setTimeout(resolve, 20));
  assert(watcher.notifications > 0); assert.throws(() => watcher.assertClean(), /default directory changed/);
});

test('socket cleanup is bounded and close errors remain reportable', async () => {
  let destroyed = false;
  const sockets = [{ destroy: () => { destroyed = true; } }];
  await assert.rejects(closeServer({ close: () => {} }, sockets, 5), /timed out/);
  assert(destroyed);
  await assert.rejects(closeServer({ close: callback => callback(new Error('close failed')) }, [], 5), /close failed/);
});
