import assert from "node:assert/strict";
// Flat declared scopes used by the production theme; resolve aliases only after
// applying the cascade so later overrides, cycles and missing roles stay visible.
export function resolveTokens(source, scopes) {
  const values = {};
  for (const [, selector, body] of source.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const name = selector
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/@import[^;]+;/g, "")
      .trim();
    if (!scopes.includes(name)) continue;
    for (const [, key, value] of body.matchAll(/--([\w-]+):\s*([^;]+);/g))
      values[key] = value.trim();
  }
  const resolved = {};
  function resolve(key, chain = []) {
    assert.ok(!chain.includes(key), "cyclic token: " + [...chain, key].join(" -> "));
    assert.ok(key in values, "missing token: " + key);
    return (resolved[key] ??= values[key].replace(/var\(--([\w-]+)\)/g, (_, dependency) =>
      resolve(dependency, [...chain, key]),
    ));
  }
  for (const key of Object.keys(values)) resolve(key);
  return resolved;
}
export const rootScopes = (theme) => [
  ":root",
  ...(theme === "dark" ? [':root[data-theme="dark"]'] : []),
];
