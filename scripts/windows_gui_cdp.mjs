// Small CDP client for the disposable, loopback-only Windows WebView test.
import { validateEndpoint } from './windows_gui_identity.mjs';

export class Cdp {
  constructor(socket) {
    this.socket = socket;
    this.nextId = 0;
    this.pending = new Map();
    socket.addEventListener('message', ({ data }) => {
      let reply;
      try {
        reply = JSON.parse(data);
        if (!reply || typeof reply !== 'object' || Array.isArray(reply)) throw new Error('invalid envelope');
      } catch {
        this.rejectPending('Malformed CDP response');
        socket.close();
        return;
      }
      const request = this.pending.get(reply.id);
      if (!request) return;
      this.pending.delete(reply.id);
      clearTimeout(request.timer);
      if (reply.error) request.reject(new Error(reply.error.message));
      else request.resolve(reply.result);
    });
    socket.addEventListener('close', () => this.rejectPending('CDP closed'));
    socket.addEventListener('error', () => this.rejectPending('CDP connection failed'));
  }

  rejectPending(message) {
    this.failure = message;
    for (const request of this.pending.values()) {
      clearTimeout(request.timer);
      request.reject(new Error(message));
    }
    this.pending.clear();
  }

  static async connect(url, port) {
    validateEndpoint(url, port);
    const socket = new WebSocket(url);
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => { socket.close(); reject(new Error('CDP open timed out')); }, 5000);
      socket.addEventListener('open', () => { clearTimeout(timer); resolve(); }, { once: true });
      socket.addEventListener('error', () => { clearTimeout(timer); reject(new Error('CDP open failed')); }, { once: true });
    });
    return new Cdp(socket);
  }

  send(method, params = {}, timeout = 10000) {
    if (this.failure) return Promise.reject(new Error(this.failure));
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP ${method} timed out`));
      }, timeout);
      this.pending.set(id, { resolve, reject, timer });
      try { this.socket.send(JSON.stringify({ id, method, params })); }
      catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  async evaluate(expression) {
    const reply = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (reply.exceptionDetails) throw new Error('WebView evaluation failed: ' + JSON.stringify(reply.exceptionDetails));
    return reply.result.value;
  }

  close() {
    this.rejectPending('CDP closed by runner');
    this.socket.close();
  }
}
