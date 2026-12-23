// Supervise only the Python startup worker and watch existing default directories.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { attempt, checkedProcess, DirectoryWatch, writeReport } from './windows_gui_lifecycle.mjs';

const [python, root, artifacts, scenario = 'invalid-profile'] = process.argv.slice(2);
assert.equal(process.platform, 'win32');
assert(['invalid-profile', 'missing-sidecar'].includes(scenario));
assert(root && artifacts && fs.existsSync(path.join(root, '.owned-startup-profile')));
const report = { passed: false, completed: [] };
const watcher = new DirectoryWatch();
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
try {
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    '[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ' +
    '@([Environment]::GetFolderPath("ApplicationData"),[Environment]::GetFolderPath("LocalApplicationData")) | ConvertTo-Json -Compress'],
  { encoding: 'utf8', timeout: 20000 });
  checkedProcess(result, 'native Known Folder query', 20);
  const folders = JSON.parse(result.stdout);
  assert.equal(folders.length, 2);
  assert(folders.every(folder => typeof folder === 'string' && path.isAbsolute(folder)));
  watcher.start(folders.map(folder => path.join(folder, 'dev.heed.mail')));
  await pause(300);
  watcher.assertClean();
  report.completed.push('default_directory_watchers');
  // Python's wide-character CreateProcess environment preserves unpaired UTF-16;
  // Node's string conversion must not replace the invalid input under test.
  report.worker_exit_code = await new Promise((resolve, reject) => {
    const child = spawn(python, [fileURLToPath(new URL('./test-windows-profile-startup.py', import.meta.url)),
      '--worker', root, artifacts, scenario], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
    const stdout = [], stderr = [];
    child.stdout.on('data', data => stdout.push(data));
    child.stderr.on('data', data => stderr.push(data));
    child.on('error', reject);
    child.on('close', code => {
      try {
        fs.writeFileSync(path.join(artifacts, 'worker.stdout.log'), Buffer.concat(stdout), { flag: 'wx' });
        fs.writeFileSync(path.join(artifacts, 'worker.stderr.log'), Buffer.concat(stderr), { flag: 'wx' });
        resolve(code);
      } catch (error) { reject(error); }
    });
  });
  assert.equal(report.worker_exit_code, 0, 'startup worker failed');
  report.completed.push('startup_cases');
  report.passed = true;
} catch (error) {
  await attempt(report, 'startup', () => { throw error; });
} finally {
  await pause(300);
  report.default_change_notifications = watcher.notifications;
  report.default_watcher_error = watcher.error?.message ?? null;
  await attempt(report, 'default_directory_check', () => watcher.assertClean());
  await attempt(report, 'watcher_close', () => watcher.close());
  writeReport(report, path.join(artifacts, 'watcher-report.json'));
  process.stdout.write(JSON.stringify(report) + '\n', () => process.exit(report.passed ? 0 : 1));
}
