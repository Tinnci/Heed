import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
const read = (file) => readFileSync(new URL(file, import.meta.url), "utf8");
import { resolveTokens, rootScopes } from "./token-resolver.mjs";
const component = read("../src/component-tokens.css");
const css = read("../src/design-tokens.css") + component;
function luminance(hex) {
  const parts = [1, 3, 5]
    .map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return parts[0] * 0.2126 + parts[1] * 0.7152 + parts[2] * 0.0722;
}
function checkTokens(source, theme) {
  const tokens = resolveTokens(source, [
    ...rootScopes(theme),
    ".heed-components",
    ...(theme === "dark"
      ? ['.heed-components[data-theme="dark"], [data-theme="dark"] .heed-components']
      : []),
  ]);
  for (const [fg, bg, min] of [
    ...["background", "card", "popover", "muted", "secondary", "accent"].flatMap((bg) => [
      ["foreground", bg, 4.5],
      ["muted-foreground", bg, 4.5],
      ["ring", bg, 3],
    ]),
    ["primary-foreground", "primary", 4.5],
    ["destructive", "background", 4.5],
  ]) {
    assert.ok(tokens[fg] && tokens[bg], `${fg}/${bg} must be resolved tokens`);
    const a = luminance(tokens[fg]),
      b = luminance(tokens[bg]);
    assert.ok((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) >= min, `${theme} ${fg}/${bg}`);
  }
}
for (const theme of ["light", "dark"])
  test(`component ${theme} semantic colors preserve text and focus contrast`, () =>
    checkTokens(css, theme));
test("later low-contrast component token overrides are rejected", () => {
  const broken =
    css +
    '\n.heed-components[data-theme="dark"], [data-theme="dark"] .heed-components { --muted-foreground: #19221d; }';
  checkTokens(broken, "light");
  assert.throws(() => checkTokens(broken, "dark"), /dark muted-foreground/);
});
test("mail components share theme tokens without importing preview or global preflight", () => {
  assert.match(css, /@custom-variant dark .*data-theme/);
  assert.doesNotMatch(read("../src/main.ts"), /foundation\.css|component-preview/);
  assert.match(read("../src/main.ts"), /mountMailList/);
  assert.doesNotMatch(read("../src/mail-list.css"), /@import ["']tailwindcss["']|preflight\.css/);
  assert.doesNotMatch(component, /:root[^{]*\{/);
  assert.match(read("../src/foundation.css"), /component-tokens/);
  assert.match(read("../src/mail-list.css"), /component-base/);
  assert.match(read("../src/app-shell.css"), /component-base/);
  assert.match(read("../src/component-base.css"), /component-tokens/);
  assert.doesNotMatch(
    read("../src/component-base.css"),
    /@import ["']tailwindcss["']|preflight\.css/,
  );
  assert.doesNotMatch(read("../index.html"), /preview/);
});
test("dependency lock only resolves npm packages through official registry", () => {
  const lock = JSON.parse(read("../package-lock.json"));
  for (const [name, pkg] of Object.entries(lock.packages)) {
    if (pkg.resolved)
      assert.equal(new URL(pkg.resolved).origin, "https://registry.npmjs.org", name);
  }
});

test("legacy and component roles agree without accent collisions", () => {
  const legacy = read("../src/style.css");
  for (const theme of ["light", "dark"]) {
    const old = resolveTokens(css + legacy, rootScopes(theme));
    const modern = resolveTokens(css, [...rootScopes(theme), ".heed-components"]);
    for (const [a, b] of [
      ["text-primary", "foreground"],
      ["surface", "background"],
      ["accent", "primary"],
      ["hover", "accent"],
      ["on-accent", "primary-foreground"],
      ["text-secondary", "muted-foreground"],
    ])
      assert.equal(old[a], modern[b]);
  }
});
