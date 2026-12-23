import type { ListRequest } from "./list-loader";

export type MessageSummary = Readonly<{
  id: string;
  internal_date: number;
  sender: string;
  subject: string;
  flags: readonly string[];
  body_cached: boolean;
}>;
export type BodyPage = Readonly<{
  version: number;
  total_chars: number | null;
  offset: number;
  end_offset: number;
  truncated: boolean;
  next_offset: number | null;
}>;
export type MessageDetail = MessageSummary & {
  readonly body: string | null;
  readonly body_page?: BodyPage;
};
export type MessagePage = { items: readonly MessageSummary[]; next_cursor: string | null };
export type MailListState = Readonly<{
  messages: readonly MessageSummary[];
  selectedId: string | null;
  mailbox: string;
  query: string | null;
  loading: boolean;
  canLoadMore: boolean;
  hasMore: boolean;
  available: boolean;
  status: string;
}>;
export type ReaderState = Readonly<{
  message: MessageSummary | null;
  body: string;
  emptyTitle: string;
  emptyText: string;
  seenLabel: string;
  seenDisabled: boolean;
  operation: string;
  bodyPage?: BodyPage;
  bodyLoading?: boolean;
  bodyUnavailable?: boolean;
}>;
export type MailWorkspaceSnapshot = Readonly<{
  list: MailListState;
  reader: ReaderState;
  selected: MessageDetail | null;
}>;
type ReaderControls = { seenDisabled: boolean; uncertain: boolean; operation: string };
type ReadRequest = Readonly<{ revision: number }>;
type AcceptedVersion = { revision: number; request: ReadRequest };

// One owner for list membership, message summaries and selection. Rendering is
// injected; neither React roots nor DOM/local draft state belong to this model.
// Existing loaders still arbitrate request generations; stop/dispose additionally
// reject late publications. There is no new I/O, credential or logging surface.
export function createMailWorkspace(
  commit: (next: MailWorkspaceSnapshot, previous: MailWorkspaceSnapshot) => void,
) {
  let stopped = false;
  let entities = new Map<string, MessageSummary>();
  let ids: string[] = [];
  let entityVersions = new Map<string, AcceptedVersion>();
  let revision = 0;
  const readRequest = (): ReadRequest => Object.freeze({ revision });
  let listRequest = readRequest();
  let readerRequest: ReadRequest | undefined;
  let bodyVersion: AcceptedVersion | undefined;
  let selectedId: string | null = null;
  let openingId: string | null = null;
  let selectedBody: string | null = null;
  let selectedBodyPage: BodyPage | undefined;
  let bodyLoading = false;
  let requestedQuery = "",
    appliedQuery: string | null = null,
    cursor: string | null = null;
  let mailbox = "收件箱",
    available = true,
    loading = true;
  let status = "正在读取本地邮件…";
  let body = "",
    emptyTitle = "选择一封邮件",
    emptyText = "在左侧打开邮件，阅读安全的纯文本正文。";
  let controls: ReaderControls = { seenDisabled: true, uncertain: false, operation: "" };

  function summary(message: MessageSummary) {
    // Do not retain RPC detail bodies on every list entity, or mutable RPC arrays.
    return Object.freeze({
      id: message.id,
      internal_date: message.internal_date,
      sender: message.sender,
      subject: message.subject,
      flags: Object.freeze([...message.flags]),
      body_cached: message.body_cached,
    });
  }
  function prune() {
    const keep = new Set(ids);
    if (selectedId) keep.add(selectedId);
    if (openingId) keep.add(openingId);
    entities = new Map([...entities].filter(([id]) => keep.has(id)));
    entityVersions = new Map([...entityVersions].filter(([id]) => keep.has(id)));
  }
  function listProjection(): MailListState {
    const messages: MessageSummary[] = [];
    for (const id of ids) {
      const entity = entities.get(id);
      if (entity) messages.push(entity);
    }
    return Object.freeze({
      messages: Object.freeze(messages),
      selectedId,
      mailbox,
      query: appliedQuery,
      loading,
      canLoadMore: !loading && requestedQuery === appliedQuery,
      hasMore: Boolean(cursor),
      available,
      status: available ? status : "已显示邮件保留，操作已暂停。",
    });
  }
  function readerProjection(): ReaderState {
    const message = selectedId ? (entities.get(selectedId) ?? null) : null;
    return Object.freeze({
      message,
      body,
      emptyTitle,
      emptyText,
      seenLabel: controls.uncertain
        ? "重试确认已读操作"
        : message?.flags.some((flag) => flag.toLowerCase() === "\\seen")
          ? "标为未读"
          : "标为已读",
      seenDisabled: !available || !message || controls.seenDisabled,
      operation: controls.operation,
      ...(selectedBodyPage ? { bodyPage: selectedBodyPage } : {}),
      ...(bodyLoading ? { bodyLoading } : {}),
      ...(selectedBodyPage && !available ? { bodyUnavailable: true } : {}),
    });
  }
  function selectedProjection(): MessageDetail | null {
    const entity = selectedId ? entities.get(selectedId) : undefined;
    return entity
      ? Object.freeze({
          ...entity,
          body: selectedBody,
          ...(selectedBodyPage ? { body_page: selectedBodyPage } : {}),
        })
      : null;
  }
  let snapshot: MailWorkspaceSnapshot = Object.freeze({
    list: listProjection(),
    reader: readerProjection(),
    selected: null,
  });
  function publish(list = true, reader = true) {
    const previous = snapshot;
    snapshot = Object.freeze({
      list: list ? listProjection() : previous.list,
      reader: reader ? readerProjection() : previous.reader,
      selected: reader ? selectedProjection() : previous.selected,
    });
    // All projections are installed before any synchronous view/DOM callback.
    commit(snapshot, previous);
  }
  function missing() {
    selectedId = null;
    openingId = null;
    selectedBody = null;
    body = "";
    selectedBodyPage = undefined;
    bodyLoading = false;
    bodyVersion = undefined;
    controls = { seenDisabled: true, uncertain: false, operation: "" };
    emptyTitle = "邮件已不在当前邮箱";
    emptyText = "请选择另一封邮件。";
    prune();
  }
  function canAccept(version: AcceptedVersion | undefined, request: ReadRequest) {
    // A response cannot replace facts accepted since it started. Reusing the
    // same reply for header/body is allowed until another request updates it.
    return !version || version.revision <= request.revision || version.request === request;
  }
  function acceptSummary(message: MessageSummary, request: ReadRequest) {
    if (!canAccept(entityVersions.get(message.id), request)) return;
    entities.set(message.id, summary(message));
    entityVersions.set(message.id, { revision: ++revision, request });
  }
  function accept(message: MessageDetail, request: ReadRequest) {
    if (selectedId !== message.id) {
      bodyVersion = undefined;
      selectedBodyPage = undefined;
    }
    selectedId = message.id;
    openingId = null;
    acceptSummary(message, request);
    // A newer summary does not invalidate a valid detail body. Conversely an
    // older detail must not erase a body accepted from a newer detail request.
    if (canAccept(bodyVersion, request)) {
      // A flags refresh must preserve already loaded chunks of the same body.
      if (
        !selectedBodyPage ||
        !message.body_page ||
        selectedBodyPage.version !== message.body_page.version ||
        selectedBodyPage.end_offset < message.body_page.end_offset
      ) {
        selectedBody = message.body;
        selectedBodyPage = message.body_page ? Object.freeze({ ...message.body_page }) : undefined;
      }
      bodyVersion = { revision: ++revision, request };
    }
    prune();
  }
  return {
    snapshot: () => snapshot,
    readRequest,
    query: () => requestedQuery,
    request: (append = false): ListRequest => ({
      query: requestedQuery,
      cursor: append ? cursor : null,
      append,
    }),
    search(query: string) {
      if (!stopped) requestedQuery = query;
    },
    setMailbox(value: string) {
      if (stopped) return;
      mailbox = value;
      publish(true, false);
    },
    listStarted(request: ListRequest) {
      if (stopped) return;
      loading = true;
      listRequest = readRequest();
      status = request.append
        ? "正在加载更多邮件…"
        : request.query
          ? `正在搜索“${request.query}”…`
          : "正在读取时间列表…";
      if (appliedQuery !== null) status += " 下方仍为上次结果。";
      publish(true, false);
    },
    listLoaded(page: MessagePage, append: boolean, request: ListRequest) {
      if (stopped) return;
      appliedQuery = request.query;
      loading = false;
      cursor = page.next_cursor;
      const previousSelected = selectedId ? entities.get(selectedId) : null;
      for (const message of page.items) {
        acceptSummary(message, listRequest);
      }
      ids = [...new Set([...(append ? ids : []), ...page.items.map((message) => message.id)])];
      // Search/pagination absence is not evidence that an opened mail was deleted.
      prune();
      status = ids.length
        ? ""
        : appliedQuery
          ? "没有找到匹配的邮件。"
          : "本地暂时没有邮件；同步后会显示在这里。";
      publish(true, previousSelected !== (selectedId ? entities.get(selectedId) : null));
    },
    listFailed(error: string, request: ListRequest) {
      if (stopped) return;
      loading = false;
      status = `${request.query ? "搜索失败" : "读取邮件失败"}：${error} ${appliedQuery !== null ? "下方保留上次结果。" : "尚未取得列表。"}请重试或清空搜索。${request.query ? ` 失败查询：“${request.query}”` : ""}`;
      publish(true, false);
    },
    readerStarted(id: string | null = null) {
      if (stopped) return;
      readerRequest = readRequest();
      bodyVersion = undefined;
      selectedId = null;
      openingId = id;
      selectedBody = null;
      body = "";
      selectedBodyPage = undefined;
      bodyLoading = false;
      controls = { seenDisabled: true, uncertain: false, operation: "" };
      emptyTitle = "正在打开邮件…";
      emptyText = "正在读取本地邮件和缓存状态。";
      prune();
      publish();
    },
    readerReadStarted() {
      if (!stopped) readerRequest = readRequest();
    },
    readerMissing() {
      if (stopped) return;
      missing();
      publish();
    },
    readerHeader(message: MessageDetail) {
      if (stopped) return;
      accept(message, readerRequest ?? readRequest());
      body = "正在读取正文…";
      controls.seenDisabled = true;
      publish();
    },
    readerBody(message: MessageDetail) {
      if (stopped) return;
      accept(message, readerRequest ?? readRequest());
      body = selectedBody ?? "当前离线，此邮件的正文尚未缓存。";
      publish();
    },
    refreshSelected(message: MessageDetail | null, request = readRequest()) {
      if (stopped) return;
      if (message) {
        accept(message, request);
        body = selectedBody ?? "当前离线，此邮件的正文尚未缓存。";
      } else missing();
      publish();
    },
    bodyLoading(value: boolean) {
      if (!stopped) {
        bodyLoading = value;
        publish(false);
      }
    },
    appendBody(message: MessageDetail) {
      if (
        stopped ||
        selectedId !== message.id ||
        selectedBody === null ||
        !selectedBodyPage ||
        !message.body_page ||
        message.body === null ||
        message.body_page.version !== selectedBodyPage.version ||
        selectedBodyPage.next_offset !== message.body_page.offset
      )
        return false;
      selectedBody += message.body;
      selectedBodyPage = Object.freeze({ ...message.body_page, offset: 0 });
      body = selectedBody;
      bodyVersion = { revision: ++revision, request: readRequest() };
      publish(false);
      return true;
    },
    readerFailed() {
      if (stopped) return;
      openingId = null;
      prune();
      if (!selectedId) {
        emptyTitle = "无法打开邮件";
        emptyText = "请重试或选择另一封邮件。";
      } else if (selectedBody === null) body = "正文未能读取，请重新打开这封邮件重试。";
      publish(false);
    },
    readerControls(patch: Partial<ReaderControls>) {
      if (stopped) return;
      controls = { ...controls, ...patch };
      publish(false);
    },
    disconnect() {
      if (stopped) return;
      available = false;
      stopped = true;
      bodyLoading = false;
      openingId = null;
      prune();
      if (selectedId && selectedBody === null)
        body = "本地邮件服务已断开，正文读取未完成。重新打开 Heed 后重试。";
      else if (!selectedId && emptyTitle === "正在打开邮件…") {
        emptyTitle = "本地邮件服务已断开";
        emptyText = "重新打开 Heed 后可继续阅读。";
      }
      publish();
    },
    dispose() {
      stopped = true;
    },
  };
}
