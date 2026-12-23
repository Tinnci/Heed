import test from 'node:test';
import assert from 'node:assert/strict';
import { Cdp } from './windows_gui_cdp.mjs';

class Socket extends EventTarget {
  sent = [];
  send(message) { this.sent.push(JSON.parse(message)); }
  reply(value) { this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify(value) })); }
  close() { this.dispatchEvent(new Event('close')); }
}

test('concurrent CDP replies are matched by id, including out-of-order errors', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  const first = client.send('first'), second = client.send('second');
  socket.reply({ id: 900, result: {} });
  socket.reply({ id: socket.sent[1].id, error: { message: 'unavailable' } });
  socket.reply({ id: socket.sent[0].id, result: { checked: true } });
  assert.deepEqual(await first, { checked: true });
  await assert.rejects(second, /unavailable/);
  assert.equal(client.pending.size, 0);
});

test('WebView exceptions cannot become successful assertions', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  const request = client.evaluate('bad expression');
  socket.reply({ id: 1, result: { exceptionDetails: { text: 'ReferenceError' }, result: {} } });
  await assert.rejects(request, /WebView evaluation failed/);
});

test('timeout rejects and a late response does not revive the request', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  await assert.rejects(client.send('slow', {}, 5), /timed out/);
  socket.reply({ id: 1, result: { stale: true } });
  assert.equal(client.pending.size, 0);
});

test('disconnect rejects every outstanding request', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  const requests = [client.send('a'), client.send('b')];
  socket.close();
  for (const request of requests) await assert.rejects(request, /CDP closed/);
  assert.equal(client.pending.size, 0);
});

test('transport send failure clears its pending timer', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  socket.send = () => { throw new Error('send failed'); };
  await assert.rejects(client.send('a'), /send failed/);
  assert.equal(client.pending.size, 0);
});

test('non-loopback endpoints are rejected before connecting', async () => {
  for (const url of ['ws://example.test:1234/', 'wss://127.0.0.1:1234/', 'ws://localhost:1234/']) {
    await assert.rejects(Cdp.connect(url, 1234), /owned loopback endpoint/);
  }
});

test('malformed CDP JSON rejects outstanding work without an uncaught callback error', async () => {
  const socket = new Socket(), client = new Cdp(socket);
  const request = client.send('waiting');
  socket.dispatchEvent(new MessageEvent('message', { data: '{bad JSON' }));
  await assert.rejects(request, /Malformed CDP/);
  await assert.rejects(client.send('after failure'), /CDP/);
  assert.equal(client.pending.size, 0);
});
