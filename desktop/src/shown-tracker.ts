type Row = { element: Element; id: string };
type Observation = { target: Element; isIntersecting: boolean; intersectionRatio: number };
type Observer = { observe(element: Element): void; disconnect(): void };

// Visibility is evidence of exposure, not evidence that the user read the mail.
export function createShownTracker(options: {
  active(): boolean;
  record(id: string): Promise<unknown>;
  failed(): void;
  observe(callback: (entries: Observation[]) => void): Observer;
  schedule(callback: () => void, delay: number): unknown;
  cancel(handle: unknown): void;
}) {
  const attempted = new Set<string>();
  const timers = new Map<Element, unknown>();
  let rows: Row[] = [];
  let observer: Observer | null = null;
  let generation = 0;

  function reset() {
    generation++;
    observer?.disconnect();
    observer = null;
    for (const handle of timers.values()) options.cancel(handle);
    timers.clear();
  }

  function refresh() {
    reset();
    if (!options.active()) return;
    const current = generation;
    const ids = new Map(rows.map((row) => [row.element, row.id]));
    observer = options.observe((entries) => {
      if (current !== generation) return;
      for (const entry of entries) {
        const id = ids.get(entry.target);
        if (!id) continue;
        if (!options.active() || !entry.isIntersecting || entry.intersectionRatio < 0.5) {
          if (timers.has(entry.target)) options.cancel(timers.get(entry.target));
          timers.delete(entry.target);
          continue;
        }
        if (attempted.has(id) || timers.has(entry.target)) continue;
        const target = entry.target;
        timers.set(
          target,
          options.schedule(() => {
            timers.delete(target);
            if (
              current !== generation ||
              !options.active() ||
              !target.isConnected ||
              attempted.has(id)
            )
              return;
            // Reserve before sending: an RPC rejection can also mean a lost receipt.
            attempted.add(id);
            void options.record(id).catch(() => options.failed());
          }, 500),
        );
      }
    });
    for (const row of rows) if (!attempted.has(row.id)) observer.observe(row.element);
  }

  return {
    replace(next: Row[]) {
      rows = next;
      refresh();
    },
    refresh,
    dispose() {
      rows = [];
      reset();
    },
  };
}
