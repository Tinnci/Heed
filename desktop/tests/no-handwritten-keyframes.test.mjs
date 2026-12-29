import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

const SRC_DIR = new URL("../src/", import.meta.url);

function collectCssFiles(dir) {
  const results = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...collectCssFiles(full));
    } else if (entry.name.endsWith(".css")) {
      results.push(full);
    }
  }
  return results;
}

test("CSS files do not define hand-written @keyframes or animation shorthands", () => {
  const root = SRC_DIR.pathname;
  const files = collectCssFiles(root);
  assert.ok(files.length > 0, "expected CSS files under desktop/src/");
  const violations = [];
  for (const file of files) {
    const rel = path.relative(root, file);
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (/^\s*@keyframes\b/.test(line) || /\banimation(?:-name)?\s*:/.test(line)) {
        violations.push(`${rel}:${i + 1}: ${line.trim()}`);
      }
    }
  }
  assert.deepEqual(
    violations,
    [],
    `Use tailwindcss-motion or Tailwind utilities instead of hand-written CSS animations:\n${violations.join("\n")}`,
  );
});
