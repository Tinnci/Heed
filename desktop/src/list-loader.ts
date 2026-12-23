export type ListRequest = { query: string; cursor: string | null; append: boolean };

// Identical in-flight requests share work. A replacement search/refresh supersedes
// earlier results, while duplicate pagination clicks cannot append the same page.
export function createListLoader<Page>(actions: {
  read(request: ListRequest): Promise<Page>;
  started?(request: ListRequest): void;
  paginateSearch?(): boolean;
  apply(page: Page, append: boolean, request: ListRequest): void;
  error(error: unknown, request: ListRequest): void;
}) {
  let revision = 0;
  let active: { request: ListRequest; promise: Promise<void> } | null = null;
  return (input: ListRequest): Promise<void> => {
    const request = { ...input };
    if (request.query && !actions.paginateSearch?.()) {
      request.append = false;
      request.cursor = null;
    }
    if (!request.append) request.cursor = null;
    if (
      active &&
      (request.append ||
        (active.request.query === request.query &&
          active.request.cursor === request.cursor &&
          active.request.append === request.append))
    )
      return active.promise;
    const current = ++revision;
    // Start in a microtask so active is installed before any read/apply callback.
    const promise = Promise.resolve()
      .then(() => actions.read(request))
      .then((page) => {
        if (current === revision) actions.apply(page, request.append, request);
        return undefined;
      })
      .catch((error) => {
        if (current === revision) actions.error(error, request);
      })
      .finally(() => {
        if (current === revision) active = null;
      });
    active = { request, promise };
    actions.started?.(request);
    return promise;
  };
}
