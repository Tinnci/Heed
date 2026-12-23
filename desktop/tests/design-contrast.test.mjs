import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolveTokens, rootScopes } from "./token-resolver.mjs";
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const css = read("../src/design-tokens.css") + read("../src/style.css");
const tokens = (source, theme) => resolveTokens(source, rootScopes(theme));
function luminance(hex) {
  assert.match(hex, /^#(?:[a-f0-9]{3}|[a-f0-9]{6})$/);
  const raw = hex.slice(1);
  const full = raw.length === 3 ? [...raw].map((v) => v + v).join("") : raw;
  const linear = [0, 2, 4]
    .map((i) => parseInt(full.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722;
}
const backgrounds = ["surface", "canvas", "list-surface", "selected", "hover"];
function check(source, theme) {
  const colors = tokens(source, theme);
  for (const [fg, bg, minimum] of [
    ...backgrounds.flatMap((bg) => [
      ["text-primary", bg, 4.5],
      ["text-secondary", bg, 4.5],
    ]),
    ["accent", "surface", 4.5],
    ["accent", "hover", 4.5],
    ["on-accent", "accent", 4.5],
    ["on-danger", "danger", 4.5],
    ["danger", "surface", 4.5],
    ...backgrounds.map((bg) => ["accent", bg, 3]),
  ]) {
    const a = luminance(colors[fg]),
      b = luminance(colors[bg]);
    const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    assert.ok(ratio >= minimum, `${theme} ${fg}/${bg}: ${ratio.toFixed(2)} < ${minimum}`);
  }
}
for (const theme of ["light", "dark"])
  test(`${theme} actual tokens meet normal text 4.5:1 and focus 3:1`, () => check(css, theme));
test("contrast gate rejects a later broken dark override without changing light results", () => {
  const broken = css + '\n:root[data-theme="dark"] { --text-secondary: #19221d; }';
  check(broken, "light");
  assert.throws(() => check(broken, "dark"), /dark text-secondary\/surface/);
});

test("theme aliases reject cycles and missing roles", () => {
  assert.throws(
    () => tokens(css + "\n:root { --heed-text: var(--text-primary); }", "light"),
    /cyclic token/,
  );
  assert.throws(
    () => tokens(css + "\n:root { --surface: var(--missing-role); }", "light"),
    /missing token/,
  );
});
