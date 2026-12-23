// Per-page ownership, independent of React/DOM. Disconnect is terminal for core
// work only; the still-live page retains theme/tools/password/explicit recovery.
export function createPageLifecycle() {
  let alive = true,
    connected = true;
  const cleanups = new Set<() => void>();
  const disconnections = new Set<() => void>();
  function own(cleanup: () => void) {
    if (!alive) cleanup();
    else cleanups.add(cleanup);
    return () => {
      cleanups.delete(cleanup);
    };
  }
  return {
    alive: () => alive,
    connected: () => alive && connected,
    own,
    onDisconnect(callback: () => void) {
      if (alive && !connected) callback();
      else if (alive) disconnections.add(callback);
      return () => {
        disconnections.delete(callback);
      };
    },
    disconnect() {
      if (!alive || !connected) return;
      connected = false;
      for (const callback of disconnections) callback();
      disconnections.clear();
    },
    dispose() {
      if (!alive) return;
      alive = false;
      disconnections.clear();
      // Every owned cleanup runs even if another resource's cleanup throws.
      try {
        for (const cleanup of cleanups) {
          try {
            cleanup();
          } catch {
            /* continue disposing */
          }
        }
      } finally {
        cleanups.clear();
      }
    },
  };
}
export type PageLifecycle = ReturnType<typeof createPageLifecycle>;
