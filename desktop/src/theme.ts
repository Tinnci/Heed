export type Theme = "light" | "dark";
export type ThemePreference = "system" | Theme;
export type ThemeState = {
  preference: ThemePreference;
  theme: Theme;
  storageFailed: boolean;
  nativeFailed: boolean;
  systemUnavailable: boolean;
};
export const themeStorageKey = "heed.theme.v1";

export function themePreference(value: unknown): ThemePreference {
  return value === "light" || value === "dark" ? value : "system";
}

/** UI-only preference: never touches the mail profile or event stream. */
export function createThemeController(port: {
  read(): unknown;
  write(preference: ThemePreference): void;
  systemDark(): boolean | null;
  subscribeSystem(changed: () => void): () => void;
  render(state: ThemeState): void;
  native?(theme: Theme | null): Promise<void>;
}) {
  let preference: ThemePreference = "system";
  let storageFailed = false;
  let nativeFailed = false;
  let disposed = false;
  let revision = 0;
  let pending = Promise.resolve();
  try {
    preference = themePreference(port.read());
  } catch {
    storageFailed = true;
  }

  const state = (): ThemeState => ({
    preference,
    theme: preference === "system" ? (port.systemDark() ? "dark" : "light") : preference,
    storageFailed,
    nativeFailed,
    systemUnavailable: port.systemDark() === null,
  });
  const render = () => {
    if (!disposed) port.render(state());
  };
  function syncNative() {
    const current = ++revision;
    const target = preference === "system" ? null : preference;
    async function runNative() {
      if (disposed || current !== revision || !port.native) return;
      let failed = false;
      try {
        await port.native(target);
      } catch {
        failed = true;
      }
      if (disposed || current !== revision) return;
      nativeFailed = failed;
      render();
    }
    // Keep native calls ordered, while skipping choices superseded before dispatch.
    pending = pending.then(() => runNative());
    return pending;
  }
  render(); // Apply before constructing the page; no asynchronous storage read.
  const unsubscribe = port.subscribeSystem(() => {
    if (preference === "system") render();
  });
  const ready = syncNative();
  return {
    state,
    ready,
    setPreference(value: unknown) {
      if (disposed) return pending;
      preference = themePreference(value);
      try {
        port.write(preference);
        storageFailed = false;
      } catch {
        storageFailed = true;
      }
      nativeFailed = false;
      render();
      return syncNative();
    },
    dispose() {
      disposed = true;
      revision++;
      unsubscribe();
    },
  };
}

/** Missing/unsupported media queries have a documented light fallback. */
export function observeSystemTheme(matchMedia: (query: string) => MediaQueryList) {
  let media: MediaQueryList | null = null;
  try {
    const candidate = matchMedia("(prefers-color-scheme: dark)");
    if (candidate.media !== "not all" && typeof candidate.matches === "boolean") media = candidate;
  } catch {
    /* Older/restricted WebViews can still use the manual choices. */
  }
  return {
    systemDark: () => media?.matches ?? null,
    subscribeSystem(changed: () => void) {
      media?.addEventListener("change", changed);
      return () => media?.removeEventListener("change", changed);
    },
  };
}
