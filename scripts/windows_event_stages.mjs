// Observe through the existing host export command, never a second SQLite/core owner.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';

export const eventStages = ['before-navigation', 'after-navigation', 'after-first-open',
  'after-maintenance', 'before-reopen-open', 'after-reopen-open'];
const openedCounts = [0, 0, 1, 1, 1, 2];
const ordinary = value => path.resolve(value.replace(/^\\\\\?\\/, ''));

export function copyEventExport(receipt, profile, artifacts, index) {
  assert(Number.isSafeInteger(index) && index >= 0 && index < eventStages.length);
  assert(receipt && typeof receipt.path === 'string' && Number.isSafeInteger(receipt.count) && receipt.count >= 0);
  const source = ordinary(receipt.path);
  const directory = ordinary(path.join(profile, 'exports'));
  assert.equal(path.dirname(source), directory, 'event export outside owned profile');
  assert(/^events-[\w-]+\.jsonl$/.test(path.basename(source)), 'not a completed event export');
  assert.equal(ordinary(fs.realpathSync(source)), source, 'event export path redirected');
  assert(fs.statSync(source).size <= 1024 * 1024, 'synthetic event export too large');
  const bytes = fs.readFileSync(source);
  const events = bytes.toString('utf8').trim().split(/\r?\n/).filter(Boolean).map(line => JSON.parse(line));
  assert.equal(events.length, receipt.count, 'host export count differs');
  assert.equal(events.filter(event => event.kind === 'opened').length, openedCounts[index], 'unexpected opened count at ' + eventStages[index]);
  const artifact = `event-stage-${index}-${eventStages[index]}.jsonl`;
  fs.writeFileSync(path.join(artifacts, artifact), bytes, { flag: 'wx' });
  return { receipt, artifact, sha256: createHash('sha256').update(bytes).digest('hex') };
}

export async function captureEventStage({ cdp, profile, artifacts, report, identity, processIndex, targetId, name }) {
  report.event_stages ??= { format_version: 1, input: 'CDP', target_id: targetId, stages: [] };
  const sequence = report.event_stages.stages.length;
  assert.equal(name, eventStages[sequence], 'missing, duplicated or reordered event stage');
  assert.equal(report.event_stages.target_id, targetId);
  // This command streams the core's fixed-upper-bound export and returns only
  // after publishing .jsonl. It neither opens mail nor adds interaction events.
  const receipt = await cdp.evaluate("window.__TAURI_INTERNALS__.invoke('export_events')");
  const saved = copyEventExport(receipt, profile, artifacts, sequence);
  const ui = await cdp.evaluate(`({
    selected: document.querySelector('.message-row[aria-current="true"]')?.dataset.messageId ?? null,
    query: document.querySelector('#search-input').value,
    focus: document.activeElement?.dataset.messageId ? 'message:' + document.activeElement.dataset.messageId :
      document.activeElement === document.querySelector('#search-form button') ? 'search-submit' : document.activeElement?.id ?? '',
    dialogs: [...document.querySelectorAll('dialog[open]')].map(dialog => dialog.id),
    rows: [...document.querySelectorAll('.message-row')].map(row => row.dataset.messageId)
  })`);
  const stage = { sequence, name, method: 'export_events', process_observation: processIndex,
    host: { pid: identity.ProcessId, created: identity.Created, path: identity.ExecutablePath }, ...saved, ui };
  report.event_stages.stages.push(stage);
  return stage;
}

export async function navigateWithoutOpening({ cdp, click, pressKey, targetId }) {
  await click('#search-input'); // Explicit CDP pointer anchor, not part of native acceptance.
  const expected = ['search-submit', 'message:' + targetId, 'search-submit', 'message:' + targetId];
  const records = [];
  for (const [index, key] of ['Tab', 'Tab', 'ShiftTab', 'Tab'].entries()) {
    await pressKey(cdp, key);
    const state = await cdp.evaluate(`({
      focus: document.activeElement === document.querySelector('#search-form button') ? 'search-submit' :
        document.activeElement?.dataset.messageId ? 'message:' + document.activeElement.dataset.messageId : '',
      selected: document.querySelector('.message-row[aria-current="true"]')?.dataset.messageId ?? null
    })`);
    assert.equal(state.focus, expected[index]);
    assert.equal(state.selected, null, 'navigation opened a message');
    records.push({ sequence: index, key, method: 'CDP', ...state });
  }
  return records;
}
