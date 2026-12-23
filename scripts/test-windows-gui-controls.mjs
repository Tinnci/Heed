import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { clickControl, fillControl, pressKey } from './windows_gui_controls.mjs';

function page({ missing = false, visible = true, disabled = false, rect = { x: 10, y: 20, width: 80, height: 30 }, hit = 'self' } = {}) {
  const child = {};
  const element = { disabled, checkVisibility: () => visible, scrollIntoView() {},
    getBoundingClientRect: () => rect, contains: target => target === child };
  return { innerWidth: 1100, innerHeight: 760, document: {
    querySelector: () => missing ? null : element,
    elementFromPoint: () => hit === 'self' ? element : hit === 'child' ? child : null,
  } };
}

test('closed, disabled, missing, occluded and off-screen controls never dispatch input', async () => {
  for (const state of [{ missing: true }, { visible: false }, { disabled: true }, { hit: 'other' },
    { rect: { x: 0, y: 0, width: 0, height: 0 } }, { rect: { x: 1100, y: 20, width: 80, height: 30 } }]) {
    const cdp = { evaluate: expression => vm.runInNewContext(expression, page(state)),
      send: () => assert.fail('unavailable control received input') };
    await assert.rejects(clickControl(cdp, '#hidden-control'), /control (unavailable|obscured|outside viewport)/);
  }
});

test('visible controls and their child hit targets receive pointer move, press and release', async () => {
  for (const hit of ['self', 'child']) {
    const inputs = [];
    const cdp = { evaluate: expression => vm.runInNewContext(expression, page({ hit })),
      send: async (method, params) => inputs.push({ method, ...params }) };
    await clickControl(cdp, '#visible');
    assert.deepEqual(inputs.map(input => [input.type, input.x, input.y]), [
      ['mouseMoved', 50, 35], ['mousePressed', 50, 35], ['mouseReleased', 50, 35]]);
  }
});

test('keyboard input sends balanced CDP key events and rejects unsupported keys', async () => {
  const inputs = [];
  const cdp = { send: async (method, params) => inputs.push({ method, ...params }) };
  await pressKey(cdp, 'Tab');
  assert.deepEqual(inputs.map(input => [input.type, input.key, input.windowsVirtualKeyCode]), [['rawKeyDown', 'Tab', 9], ['keyUp', 'Tab', 9]]);
  await assert.rejects(pressKey(cdp, 'unmapped'), /unsupported test key/);
  assert.equal(inputs.length, 2);
  await pressKey(cdp, 'ShiftTab');
  assert.deepEqual(inputs.slice(2).map(input => [input.type, input.key, input.code, input.windowsVirtualKeyCode, input.modifiers]),
    [['rawKeyDown', 'Tab', 'Tab', 9, 8], ['keyUp', 'Tab', 'Tab', 9, 8]]);
  await pressKey(cdp, 'Enter');
  assert.deepEqual(inputs.slice(4), [
    { method: 'Input.dispatchKeyEvent', type: 'keyDown', text: '\r', unmodifiedText: '\r', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 },
    { method: 'Input.dispatchKeyEvent', type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 },
  ]);
});

test('form filling rejects hidden inputs before sending text and replaces through CDP input', async () => {
  await assert.rejects(fillControl({ evaluate: expression => vm.runInNewContext(expression, page({ visible: false })),
    send: () => assert.fail('hidden input received text') }, '#password', 'synthetic'), /unavailable/);
  const inputs = [];
  await fillControl({ evaluate: expression => vm.runInNewContext(expression, page()),
    send: async (method, params) => inputs.push({ method, ...params }) }, '#port', '3143');
  assert.deepEqual(inputs.slice(-3).map(input => [input.method, input.type, input.modifiers, input.text]), [
    ['Input.dispatchKeyEvent', 'rawKeyDown', 2, undefined], ['Input.dispatchKeyEvent', 'keyUp', 2, undefined],
    ['Input.insertText', undefined, undefined, '3143']]);
});
