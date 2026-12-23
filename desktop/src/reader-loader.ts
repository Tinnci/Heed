// A selection owns its UI updates only until the next selection begins.
export function createReaderLoader<M extends { id: string; body: string | null }, O>(
  api: {
    get(id: string): Promise<M | null>;
    fetch(id: string): Promise<unknown>;
    operation(id: string): Promise<O>;
    record(id: string): Promise<unknown>;
  },
  view: {
    reset(id: string): void;
    readStarted?(): void;
    missing(): void;
    header(message: M): void;
    body(message: M): void;
    operation(operation: O): void;
    error(error: unknown): void;
    operationError?(error: unknown): void;
    eventError(): void;
  },
) {
  let selection = 0;
  const load = async (id: string, online: boolean): Promise<boolean> => {
    const request = ++selection;
    const current = () => request === selection;
    view.reset(id);
    try {
      view.readStarted?.();
      let message = await api.get(id);
      if (!current()) return false;
      if (!message) {
        view.missing();
        return false;
      }
      view.header(message);
      if (message.body === null && online) {
        await api.fetch(id);
        if (!current()) return false;
        view.readStarted?.();
        message = await api.get(id);
        if (!current()) return false;
        if (!message) {
          view.missing();
          return false;
        }
      }
      view.body(message);
      let operation: O;
      try {
        operation = await api.operation(id);
      } catch (error) {
        if (current()) (view.operationError ?? view.error)(error);
        return false;
      }
      if (!current()) return false;
      view.operation(operation);
      // Log only the selection that reached the completed reading view.
      try {
        await api.record(id);
      } catch {
        if (current()) view.eventError();
      }
      return current();
    } catch (error) {
      if (current()) view.error(error);
      return false;
    }
  };
  // Invalidate in-flight continuations without replaying or aborting core work.
  return Object.assign(load, {
    cancel() {
      selection++;
    },
  });
}
