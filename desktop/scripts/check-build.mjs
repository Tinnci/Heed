import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { build } from 'vite';

const result = await build({ build: { write: false }, logLevel: 'error' });
const outputs = (Array.isArray(result) ? result : [result]).flatMap(item => item.output);
const modules = outputs.filter(item => item.type === 'chunk').flatMap(item => Object.keys(item.modules));
const forbidden = /tests\/dom|component-preview|workspace-preview|foundation\.css|@fontsource|node_modules\/shadcn\/dist|lucide-react|tw-animate-css/;
assert.ok(modules.some(name => name.endsWith('/src/mail-list.tsx')), 'production list must be included');
assert.ok(modules.some(name => name.endsWith('/src/app-shell.tsx')), 'production shell must be included');
assert.ok(modules.some(name => name.endsWith('/src/mail-reader.tsx')), 'production reader must be included');
assert.ok(!modules.some(name => forbidden.test(name)), 'preview/CLI/font-only modules must be absent');
assert.deepEqual(outputs.filter(item => item.fileName.endsWith('.html')).map(item => item.fileName), ['index.html']);
assert.ok(!outputs.some(item => /\.(woff2?|ttf)$/.test(item.fileName)), 'preview fonts must not ship');
const report = { node: process.version, passed: true, outputs: outputs.map(item => ({ name: item.fileName,
  bytes: Buffer.byteLength(item.type === 'chunk' ? item.code : item.source) })),
  modules: [...new Set(modules)].map(name => name.replace(process.cwd() + '/', '')).sort() };
await writeFile(process.argv[2], JSON.stringify(report, null, 2) + '\n');
console.log('Production module/asset audit passed');
