import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { copyEventExport, captureEventStage, navigateWithoutOpening } from './windows_event_stages.mjs';
import { pressKey } from './windows_gui_controls.mjs';

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'heed-event-copy-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const profile = path.join(root, 'profile'), artifacts = path.join(root, 'artifacts');
  fs.mkdirSync(path.join(profile, 'exports'), { recursive: true }); fs.mkdirSync(artifacts);
  const source = path.join(profile, 'exports', 'events-one.jsonl'); fs.writeFileSync(source, '');
  return { profile, artifacts, receipt: { path: source, count: 0 } };
}

test('completed host export bytes are copied once with a digest', t => {
  const f = fixture(t), r = copyEventExport(f.receipt, f.profile, f.artifacts, 0);
  assert.equal(r.sha256, createHash('sha256').update('').digest('hex'));
  assert.equal(fs.readFileSync(path.join(f.artifacts, r.artifact), 'utf8'), '');
  assert.throws(() => copyEventExport(f.receipt, f.profile, f.artifacts, 0), /EEXIST/);
});

test('foreign path, partial file, count mismatch and unexpected opens cannot be certified', t => {
  const f = fixture(t);
  for (const receipt of [{ ...f.receipt, path: path.join(f.profile, 'events-one.jsonl') },
    { ...f.receipt, path: f.receipt.path + '.part' }, { ...f.receipt, count: 1 }, { ...f.receipt, count: false }])
    assert.throws(() => copyEventExport(receipt, f.profile, f.artifacts, 0));
  fs.writeFileSync(f.receipt.path, JSON.stringify({ kind: 'opened' }) + '\n');
  assert.throws(() => copyEventExport({ ...f.receipt, count: 1 }, f.profile, f.artifacts, 0), /opened count/);
  assert.deepEqual(fs.readdirSync(f.artifacts), []);
});

test('raw export resource size is bounded before copying', t => {
  const f = fixture(t); fs.writeFileSync(f.receipt.path, Buffer.alloc(1024 * 1024 + 1));
  assert.throws(() => copyEventExport(f.receipt, f.profile, f.artifacts, 0), /too large/);
});

test('checkpoint invokes only the supported export command and ties host to the artifact', async t => {
  const f = fixture(t), calls = [], ui = { selected: null, query: '', focus: 'search-input', dialogs: [], rows: ['mail', 'other'] };
  const cdp = { evaluate: async expression => { calls.push(expression); return calls.length === 1 ? f.receipt : ui; } };
  const report = {}, args = { cdp, ...f, report, identity: { ProcessId: 42, Created: 'created', ExecutablePath: 'owned.exe' },
    processIndex: 0, targetId: 'mail', name: 'before-navigation' };
  const stage = await captureEventStage(args);
  assert.equal(calls[0], "window.__TAURI_INTERNALS__.invoke('export_events')");
  assert.deepEqual(stage.host, { pid: 42, created: 'created', path: 'owned.exe' });
  assert.equal(report.event_stages.input, 'CDP');
  assert.deepEqual(stage.ui, ui);
  await assert.rejects(captureEventStage(args), /reordered/);
  assert.equal(calls.length, 2, 'bad sequence must not perform another export');
});

test('export failure stops checkpoint before any UI observation or follow-up', async t => {
  const f = fixture(t); let calls = 0;
  await assert.rejects(captureEventStage({ ...f, report: {}, targetId: 'mail', name: 'before-navigation',
    cdp: { evaluate: async () => { calls++; throw new Error('export failed'); } } }), /export failed/);
  assert.equal(calls, 1); assert.deepEqual(fs.readdirSync(f.artifacts), []);
});

test('CDP navigation is bounded and records every actual focus result', async () => {
  const sent = [], clicks = [], focuses = ['search-submit', 'message:mail', 'search-submit', 'message:mail'];
  const observations = await navigateWithoutOpening({ targetId: 'mail', click: async x => clicks.push(x),
    pressKey, cdp: { send: async (method, params) => sent.push({ method, ...params }),
      evaluate: async () => ({ focus: focuses.shift(), selected: null }) } });
  assert.equal(sent.length, 8);
  assert(sent.every(p => p.method === 'Input.dispatchKeyEvent' && p.key === 'Tab'));
  assert.deepEqual(sent.map(p => p.modifiers ?? 0), [0, 0, 0, 0, 8, 8, 0, 0]);
  assert.deepEqual(clicks, ['#search-input']);
  assert.equal(observations.length, 4); assert(observations.every(r => r.method === 'CDP'));
});

test('background focus or navigation selection stops remaining keys', async () => {
  for (const state of [{ focus: '', selected: null }, { focus: 'search-submit', selected: 'mail' }]) {
    let sends = 0;
    await assert.rejects(navigateWithoutOpening({ targetId: 'mail', click: async () => {},
      pressKey: async () => sends++, cdp: { evaluate: async () => state } }));
    assert.equal(sends, 1);
  }
});
