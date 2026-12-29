import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

const SRC_DIR = new URL("../src/", import.meta.url);
const COMPONENT_BASE = new URL("../src/component-base.css", import.meta.url);
const DIST_ASSETS = new URL("../dist/assets/", import.meta.url);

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

test("component-base.css declares Tailwind layer order before imports", () => {
  const css = fs.readFileSync(COMPONENT_BASE, "utf8");
  const layerOrder = css.indexOf("@layer theme, base, components, utilities;");
  const firstImport = css.indexOf("@import ");
  assert.ok(layerOrder >= 0, "expected @layer theme, base, components, utilities; declaration");
  assert.ok(firstImport > layerOrder, "@layer order statement must appear before @import rules");
});

test("CSS rules setting border-style must also specify border-width", () => {
  const root = SRC_DIR.pathname;
  const files = collectCssFiles(root);
  const violations = [];
  for (const file of files) {
    const rel = path.relative(root, file);
    const content = fs.readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const blocks = content.matchAll(/([^{}]+)\{([^{}]+)\}/g);
    for (const match of blocks) {
      const selector = match[1].trim().replace(/\s+/g, " ");
      const body = match[2];
      const setsBorderStyle = /\bborder-style\s*:/.test(body);
      const setsBorderWidth = /\bborder(?:-width|-(?:top|right|bottom|left)-width)?\s*:/.test(body);
      if (setsBorderStyle && !setsBorderWidth) {
        violations.push(`${rel}: ${selector}`);
      }
    }
  }
  assert.deepEqual(
    violations,
    [],
    `Without Tailwind preflight, border-style without border-width defaults to 3px medium borders:\n${violations.join("\n")}`,
  );
});

test("built CSS keeps @layer base ordered before @layer utilities", () => {
  if (!fs.existsSync(DIST_ASSETS)) return;
  const cssFiles = fs.readdirSync(DIST_ASSETS).filter((name) => name.endsWith(".css"));
  for (const file of cssFiles) {
    const css = fs.readFileSync(path.join(DIST_ASSETS.pathname, file), "utf8");
    const baseIdx = css.indexOf("@layer base");
    const utilIdx = css.indexOf("@layer utilities");
    if (baseIdx >= 0 && utilIdx >= 0) {
      assert.ok(
        baseIdx < utilIdx,
        `${file}: @layer base (${baseIdx}) must appear before @layer utilities (${utilIdx})`,
      );
    }
  }
});
