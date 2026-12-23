type Intent = { command_id: string; entry_id: string; seen: boolean };

function assertCurrent(current: () => boolean) {
  if (!current()) throw new Error("已读操作视图已失效");
}

// Keep an uncertain local submission distinct from a new user toggle.
export function createSeenSubmitter<O extends { command_id: string }>(api: {
  newId(): string;
  send(intent: Intent): Promise<O>;
  find(commandId: string): Promise<O | null>;
}) {
  const uncertain = new Map<string, Intent>();
  const active = new Map<string, Promise<O>>();
  function acknowledge(entryId: string, operation: O) {
    if (uncertain.get(entryId)?.command_id === operation.command_id) uncertain.delete(entryId);
  }
  return {
    uncertain(entryId: string) {
      return uncertain.has(entryId);
    },
    acknowledge,
    submit(entryId: string, seen: boolean, current: () => boolean = () => true): Promise<O> {
      const running = active.get(entryId);
      if (running) return running;
      const previous = uncertain.get(entryId);
      const intent = previous ?? { command_id: api.newId(), entry_id: entryId, seen };
      uncertain.set(entryId, intent);
      const promise = Promise.resolve()
        .then(async () => {
          assertCurrent(current);
          // Query failure must not trigger another send. The next retry keeps this ID.
          const existing = previous ? await api.find(intent.command_id) : null;
          assertCurrent(current);
          const operation = existing ?? (await api.send({ ...intent }));
          assertCurrent(current);
          if (operation.command_id !== intent.command_id) throw new Error("已读操作回执不匹配");
          acknowledge(entryId, operation);
          return operation;
        })
        .finally(() => {
          active.delete(entryId);
        });
      active.set(entryId, promise);
      return promise;
    },
  };
}
