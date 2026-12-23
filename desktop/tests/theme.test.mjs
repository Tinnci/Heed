import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createThemeController, observeSystemTheme, themeStorageKey } from "../src/theme.ts";

function fixture(value, dark = false, overrides = {}) {
  const output = [],
    calls = [],
    writes = [];
  let changed,
    unsubscribed = 0;
  const storage = { value };
  const media = { dark };
  const port = {
    read: () => storage.value,
    write: (value) => {
      storage.value = value;
      writes.push(value);
    },
    systemDark: () => media.dark,
    subscribeSystem: (callback) => {
      changed = callback;
      return () => {
        unsubscribed++;
      };
    },
    render: (state) => output.push(state),
    native: async (value) => {
      calls.push(value);
    },
    ...overrides,
  };
  const controller = createThemeController(port);
  return {
    controller,
    output,
    calls,
    writes,
    storage,
    port,
    system(value) {
      media.dark = value;
      changed();
    },
    unsubscribed: () => unsubscribed,
  };
}
const latest = (f) => f.output.at(-1);
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((a, b) => {
    resolve = a;
    reject = b;
  });
  return { promise, resolve, reject };
};

test("all six preference/system combinations render synchronously and only persist preference", async () => {
  assert.equal(themeStorageKey, "heed.theme.v1");
  for (const preference of ["system", "light", "dark"])
    for (const dark of [false, true]) {
      const f = fixture(preference, dark);
      assert.equal(
        latest(f).theme,
        preference === "system" ? (dark ? "dark" : "light") : preference,
      );
      assert.equal(latest(f).preference, preference);
      assert.deepEqual(f.calls, []);
      await f.controller.ready;
      assert.deepEqual(f.calls, [preference === "system" ? null : preference]);
      f.system(!dark);
      assert.equal(
        latest(f).theme,
        preference === "system" ? (dark ? "light" : "dark") : preference,
      );
      assert.deepEqual(f.writes, []);
      assert.equal(f.calls.length, 1, "system events must not force native theme");
      await f.controller.setPreference("dark");
      f.system(true);
      await f.controller.setPreference("system");
      assert.equal(latest(f).theme, "dark");
      f.system(false);
      assert.equal(latest(f).theme, "light");
      assert.deepEqual(f.writes, ["dark", "system"]);
    }
});
test("invalid stored values and unavailable system information use explicit light fallback", async () => {
  for (const value of [undefined, null, "", "sepia", {}, 1]) {
    const f = fixture(value, null);
    assert.deepEqual(latest(f), {
      preference: "system",
      theme: "light",
      storageFailed: false,
      nativeFailed: false,
      systemUnavailable: true,
    });
    await f.controller.ready;
  }
  for (const get of [
    () => {
      throw Error("unavailable");
    },
    () => ({ media: "not all", matches: false }),
  ]) {
    const source = observeSystemTheme(get);
    assert.equal(source.systemDark(), null);
    source.subscribeSystem(() => assert.fail())();
  }
});
test("storage access/read/write failure preserves current page and later successful save clears warning", async () => {
  for (const read of [
    () => {
      throw Error("read failed");
    },
    () => {
      const scope = {
        get localStorage() {
          throw Error("access denied");
        },
      };
      return scope.localStorage.getItem(themeStorageKey);
    },
  ]) {
    const f = fixture("light", true, { read });
    assert.equal(latest(f).storageFailed, true);
    assert.equal(latest(f).theme, "dark");
    await f.controller.setPreference("light");
    assert.equal(latest(f).storageFailed, false);
  }
  const f = fixture("light");
  f.port.write = () => {
    throw Error("quota");
  };
  await f.controller.setPreference("dark");
  assert.equal(latest(f).theme, "dark");
  assert.equal(latest(f).storageFailed, true);
  assert.equal(f.storage.value, "light", "failed write retains old preference for reopen");
  f.port.write = (value) => {
    f.storage.value = value;
  };
  await f.controller.setPreference("system");
  assert.equal(latest(f).storageFailed, false);
  assert.equal(f.storage.value, "system");
  await f.controller.setPreference("dark");
  const reopened = fixture(f.storage.value);
  assert.equal(latest(reopened).theme, "dark");
  await reopened.controller.ready;
});
test("optional native queue is serialized, skips stale choices and cannot overwrite current page", async () => {
  for (const fails of [true, false]) {
    const first = deferred(),
      last = deferred(),
      calls = [];
    const f = fixture("light", false, {
      native: (value) => {
        calls.push(value);
        return calls.length === 1 ? first.promise : last.promise;
      },
    });
    await Promise.resolve(); // startup call is in flight
    const dark = f.controller.setPreference("dark");
    const system = f.controller.setPreference("system");
    f.system(true);
    assert.equal(latest(f).theme, "dark", "page is usable while native never settles");
    assert.equal(latest(f).preference, "system");
    assert.equal(f.storage.value, "system");
    assert.deepEqual(calls, ["light"], "at most one in flight");
    if (fails) first.reject(Error("old native failure"));
    else first.resolve();
    await dark;
    assert.equal(latest(f).nativeFailed, false);
    await Promise.resolve();
    assert.deepEqual(calls, ["light", null]);
    last.resolve();
    await system;
    assert.equal(latest(f).theme, "dark");
  }
});
test("native failure and storage failure are independent and queue recovers on next choice", async () => {
  const f = fixture("light", false, {
    write: () => {
      throw Error("disk");
    },
    native: async () => {
      throw Error("native");
    },
  });
  await f.controller.setPreference("dark");
  assert.equal(latest(f).storageFailed, true);
  assert.equal(latest(f).nativeFailed, true);
  f.port.native = async () => {};
  await f.controller.setPreference("light");
  assert.equal(latest(f).nativeFailed, false);
  assert.equal(latest(f).storageFailed, true);
  const disabled = fixture("dark", false, { native: undefined });
  await disabled.controller.ready;
  assert.equal(latest(disabled).theme, "dark");
  assert.deepEqual(disabled.calls, []);
});
test("dispose removes subscription and prevents stale completion or pending writes", async () => {
  const pending = deferred();
  const f = fixture("light", false, { native: () => pending.promise });
  await Promise.resolve();
  f.controller.dispose();
  const count = f.output.length;
  f.system(true);
  const ignored = f.controller.setPreference("dark");
  pending.reject(Error("late"));
  await ignored;
  assert.equal(f.output.length, count);
  assert.deepEqual(f.writes, []);
  assert.equal(f.unsubscribed(), 1);
  const listeners = new Set();
  const media = {
    media: "(prefers-color-scheme: dark)",
    matches: true,
    addEventListener: (_, fn) => listeners.add(fn),
    removeEventListener: (_, fn) => listeners.delete(fn),
  };
  const source = observeSystemTheme(() => media);
  for (let i = 0; i < 2; i++) {
    const current = createThemeController({
      read: () => null,
      write: () => {},
      render: () => {},
      ...source,
    });
    assert.equal(listeners.size, 1);
    current.dispose();
    assert.equal(listeners.size, 0);
    await current.ready;
  }
});
test("single initialization precedes page construction and mail startup; native adapter ships disabled", () => {
  const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8");
  assert.ok(main.indexOf("const theme = createThemeController(") < main.indexOf("app.innerHTML ="));
  assert.ok(main.indexOf("app.innerHTML =") < main.lastIndexOf("start()"));
  assert.ok(!main.includes(".setTheme("));
  const capability = JSON.parse(
    readFileSync(new URL("../src-tauri/capabilities/default.json", import.meta.url), "utf8"),
  );
  assert.deepEqual(capability.permissions, ["core:default", "process:allow-restart"]);
});
