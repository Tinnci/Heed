// CDP input helpers for the isolated, ownership-verified Windows GUI runner.
// This function is serialized into the page. Inspect only; never force a hidden
// dialog open or invoke an element's click handler from JavaScript.
export function controlPoint(selector) {
  const element = document.querySelector(selector);
  if (!element || element.disabled || !element.checkVisibility({ checkVisibilityCSS: true })) {
    throw new Error(`control unavailable: ${selector}`);
  }
  element.scrollIntoView({ block: 'center', inline: 'nearest' });
  const rect = element.getBoundingClientRect();
  const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
  if (!(rect.width > 0 && rect.height > 0 && x >= 0 && y >= 0 && x < innerWidth && y < innerHeight)) {
    throw new Error(`control outside viewport: ${selector}`);
  }
  const hit = document.elementFromPoint(x, y);
  if (hit !== element && !element.contains(hit)) throw new Error(`control obscured: ${selector}`);
  return { x, y };
}

export async function clickControl(cdp, selector) {
  const point = await cdp.evaluate(`(${controlPoint.toString()})(${JSON.stringify(selector)})`);
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
}

export async function pressKey(cdp, key) {
  if (key === 'ShiftTab') {
    for (const type of ['rawKeyDown', 'keyUp']) {
      await cdp.send('Input.dispatchKeyEvent', { type, key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9, modifiers: 8 });
    }
    return;
  }
  const windowsVirtualKeyCode = { Tab: 9, Enter: 13, Escape: 27, End: 35, Home: 36, ArrowDown: 40 }[key];
  if (!windowsVirtualKeyCode) throw new Error(`unsupported test key: ${key}`);
  for (const type of ['rawKeyDown', 'keyUp']) {
    // Chromium's default button/form Enter activation needs its character event.
    // keyDown + text asks CDP to generate it; rawKeyDown alone only sends keydown.
    const event = key === 'Enter' && type === 'rawKeyDown'
      ? { type: 'keyDown', text: '\r', unmodifiedText: '\r' } : { type };
    await cdp.send('Input.dispatchKeyEvent', { ...event, key, code: key, windowsVirtualKeyCode });
  }
}

export async function fillControl(cdp, selector, text) {
  await clickControl(cdp, selector);
  for (const type of ['rawKeyDown', 'keyUp']) {
    await cdp.send('Input.dispatchKeyEvent', { type, key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 2 });
  }
  await cdp.send('Input.insertText', { text });
}
