import assert from 'node:assert/strict';
import fs from 'node:fs';

export async function attempt(report, phase, action) {
  try { await action(); return true; }
  catch (error) {
    report.passed = false;
    (report.failures ??= []).push({ phase, error: String(error.message ?? error),
      code: error.code ?? null, returncode: error.returncode ?? null,
      timed_out: error.timed_out ?? false, timeout_seconds: error.timeout_seconds ?? null });
    return false;
  }
}

export function checkedProcess(result, label, timeoutSeconds) {
  if (result.status === 0 && !result.error) return result;
  const error = new Error(`${label}: ${result.error?.message ?? result.stderr ?? 'failed'}`);
  error.returncode = result.status;
  error.timed_out = result.error?.code === 'ETIMEDOUT';
  error.timeout_seconds = timeoutSeconds;
  throw error;
}

export function writeReport(report, destination, write = fs.writeFileSync, stderr = value => process.stderr.write(value)) {
  try { write(destination, JSON.stringify(report, null, 2), { flag: 'wx' }); return true; }
  catch (error) {
    report.passed = false;
    stderr(`GUI final report could not be written: ${error.message}\n`);
    return false;
  }
}

export class DirectoryWatch {
  constructor(watch = fs.watch) { this.watch = watch; this.handles = []; this.notifications = 0; this.error = null; }
  start(directories) {
    // A missing default directory is a failed prerequisite; never create it.
    for (const directory of directories) {
      const handle = this.watch(directory, { recursive: true }, () => { this.notifications++; });
      handle.on('error', error => { this.error = error; });
      this.handles.push(handle);
    }
  }
  assertClean() {
    assert(!this.error, 'default-directory watcher failed');
    assert.equal(this.notifications, 0, 'a default directory changed during the run');
  }
  close() { for (const handle of this.handles) handle.close(); }
}

export function closeServer(server, sockets, timeout = 2000) {
  for (const socket of sockets) socket.destroy();
  if (!server) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('loopback server close timed out')), timeout);
    try {
      server.close(error => {
        clearTimeout(timer);
        if (error) reject(error); else resolve();
      });
    } catch (error) { clearTimeout(timer); reject(error); }
  });
}
