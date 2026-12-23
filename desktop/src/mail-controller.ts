import {
  createMailWorkspace,
  type MailWorkspaceSnapshot,
  type MessageDetail,
  type MessagePage,
  type MessageSummary,
} from "./mail-workspace.ts";
import { createListLoader } from "./list-loader.ts";
import { createReaderLoader } from "./reader-loader.ts";
import { createSeenSubmitter } from "./seen-submitter.ts";
import { literalSearchQuery } from "./search-query.ts";
import { describeOperation } from "./operation-state.ts";
import { describeSync, type SyncStatus } from "./sync-status.ts";
import { checkedCapabilities } from "./maintenance-capabilities.ts";
import { formatCoreError } from "./core-errors.ts";
import type { CoreMethods } from "./generated/core-api.ts";
import type { PageLifecycle } from "./page-lifecycle.ts";

export type MailProfile = Readonly<{
  account_id: string | null;
  mailbox: string | null;
  online: boolean;
  setup_blocked?: boolean;
  credential_error?: string | null;
}>;
export type MailboxSummary = Readonly<{
  account_id: string;
  mailbox: string;
  mailbox_id: string;
  message_count: number;
  unread_count: number;
  last_success_at: number | null;
  sync_phase: string;
}>;
type SeenOperation = { command_id: string; status: string; desired_seen: boolean };
export type MailServiceState = Readonly<{
  sync: Readonly<ReturnType<typeof describeSync>>;
  configured: boolean;
  canSync: boolean;
  syncBusy: boolean;
  connected: boolean;
  readOnly: boolean;
  coreVersion?: string | null;
}>;

// One instance owns mail I/O orchestration and observations. The workspace owns
// entities/projections; loaders and submitter keep their existing request/intent
// arbitration. Ports contain no DOM, React roots or credential-bearing state.
const errorText = (error: unknown) => formatCoreError(error);
const isSeen = (message: MessageSummary) =>
  message.flags.some((flag) => flag.toLowerCase() === "\\seen");

export function createMailController(
  page: PageLifecycle,
  ports: {
    profile: () => Promise<MailProfile>;
    rpc: <T>(method: string, params?: Record<string, unknown>) => Promise<T>;
    newCommandId: () => string;
    formatDate: (seconds: number) => string;
    commit: (next: MailWorkspaceSnapshot, previous: MailWorkspaceSnapshot) => void;
    service: (next: MailServiceState) => void;
    ready: (profile: MailProfile, capabilities: readonly string[]) => void;
    startupFailed: () => void;
    banner: (message: string) => void;
    clearBanner: () => void;
    mailboxes?: (items: readonly MailboxSummary[]) => void;
    opened: (id: string, keyboard: boolean) => void;
    every: (callback: () => void, delay: number) => () => void;
  },
) {
  const workspace = createMailWorkspace(ports.commit);
  let profile: MailProfile = Object.freeze({ account_id: null, mailbox: null, online: false });
  let service: MailServiceState = Object.freeze({
    sync: Object.freeze({
      ...describeSync(null, false, String),
      phase: "starting",
      summary: "启动中",
      guidance: "正在读取本地同步状态。",
    }),
    configured: false,
    canSync: false,
    syncBusy: false,
    connected: true,
    readOnly: false,
  });
  let readerRevision = 0;
  let bodyRequest: symbol | null = null;
  let operationPoll: symbol | null = null;
  let pendingCommand: string | null = null;
  let displayedSyncAt: number | null = null;
  let listLoadedSeq = 0;
  let starting: Promise<void> | undefined;
  let localSearch = false;
  let hasListMailboxes = false;
  let mailboxes: readonly MailboxSummary[] = [];
  let selectedMailbox: { account_id: string; mailbox: string } | null = null;
  const formatDate = ports.formatDate;
  function currentSelection(revision: number, id: string) {
    return (
      page.connected() && revision === readerRevision && workspace.snapshot().selected?.id === id
    );
  }
  function showBanner(message: string) {
    if (page.connected()) ports.banner(message);
  }
  function publishService(patch: Partial<MailServiceState>) {
    if (!page.alive()) return;
    service = Object.freeze({
      ...service,
      ...patch,
      sync: Object.freeze({ ...(patch.sync ?? service.sync) }),
    });
    ports.service(service);
  }
  async function call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    if (!page.connected()) throw new Error("本地邮件服务不可用");
    return ports.rpc<T>(method, params);
  }

  const loadList = createListLoader<MessagePage>({
    paginateSearch: () => localSearch,
    started: (request) => workspace.listStarted(request),
    async read(request) {
      if (localSearch) {
        const result = await call<{
          items: MessageSummary[];
          page: { next_cursor: string | null };
        }>("search_local", {
          query: request.query,
          cursor: request.cursor,
          limit: 100,
          account_id: selectedMailbox ? selectedMailbox.account_id : profile.account_id,
          mailbox: selectedMailbox ? selectedMailbox.mailbox : profile.mailbox,
        });
        return { items: result.items, next_cursor: result.page.next_cursor };
      }
      if (request.query) {
        return {
          items: await call<MessageSummary[]>("search", {
            query: literalSearchQuery(request.query),
            limit: 100,
          }),
          next_cursor: null,
        };
      }
      const params: Record<string, unknown> = { cursor: request.cursor, limit: 100 };
      if (selectedMailbox) {
        params.account_id = selectedMailbox.account_id;
        params.mailbox = selectedMailbox.mailbox;
      }
      return call<MessagePage>("list_messages", params);
    },
    apply(nextPage, append, request) {
      listLoadedSeq++;
      workspace.listLoaded(nextPage, append, request);
    },
    error: (error, request) => workspace.listFailed(errorText(error), request),
  });

  async function refreshMailboxes() {
    if (!hasListMailboxes || !page.alive() || !page.connected()) return;
    try {
      const result = await call<{ items: MailboxSummary[] }>("list_mailboxes", {});
      if (!page.alive() || !page.connected()) return;
      mailboxes = Object.freeze(Array.isArray(result?.items) ? result.items : []);
      ports.mailboxes?.(mailboxes);
    } catch {
      // Non-fatal: older cores or mock RPCs may not support list_mailboxes.
    }
  }
  function selectMailbox(selection: { account_id: string; mailbox: string } | null) {
    if (!page.connected()) return Promise.resolve();
    selectedMailbox = selection;
    workspace.setMailbox(selection ? selection.mailbox : (profile.mailbox ?? "本地邮箱"));
    return loadMessages(false);
  }
  async function loadMessages(append = false) {
    if (!page.alive() || !page.connected()) return;
    await loadList(workspace.request(append));
  }

  const seenSubmitter = createSeenSubmitter<SeenOperation>({
    newId: ports.newCommandId,
    send: (intent) => call("set_seen", intent),
    find: (commandId) => call("get_operation", { command_id: commandId }),
  });

  const loadReader = createReaderLoader<MessageDetail, SeenOperation | null>(
    {
      get: (id) => call("get_message", { id, max_chars: 32000 }),
      fetch: (id) => call("fetch_body", { id }),
      operation: (id) => call("get_entry_operation", { id }),
      record: (id) => call("record_interaction", { entry_id: id, kind: "opened" }),
    },
    {
      reset(id) {
        readerRevision++;
        bodyRequest = null;
        operationPoll = null;
        ports.clearBanner();
        pendingCommand = null;
        workspace.readerStarted(id);
      },
      missing() {
        workspace.readerMissing();
        showBanner("这封邮件已不在当前邮箱。列表将刷新。");
        void loadMessages();
      },
      header: (message) => workspace.readerHeader(message),
      body: (message) => workspace.readerBody(message),
      readStarted: () => workspace.readerReadStarted(),
      operation(operation) {
        const selected = workspace.snapshot().selected;
        if (operation) {
          if (selected) seenSubmitter.acknowledge(selected.id, operation);
          const meaning = describeOperation(operation.status, profile.online);
          workspace.readerControls({ operation: meaning.description });
          if (meaning.pending) pendingCommand = operation.command_id;
        }
        updateSeenButton();
      },
      error(error) {
        workspace.readerFailed();
        showBanner(`无法打开邮件：${errorText(error)}`);
      },
      eventError() {
        showBanner("邮件已打开，但本次阅读事件未能保存。");
      },
      operationError(error) {
        workspace.readerControls({
          operation: "无法确认已读操作状态，标记操作已暂停。重新打开这封邮件可重试。",
          seenDisabled: true,
        });
        showBanner(`操作状态查询失败：${errorText(error)}`);
      },
    },
  );

  async function openMessage(id: string, keyboard = false) {
    if (!page.connected()) return;
    const loading = loadReader(id, profile.online);
    const revision = readerRevision;
    const completed = await loading;
    if (completed && currentSelection(revision, id)) ports.opened(id, keyboard);
  }

  async function loadMoreBody() {
    const selected = workspace.snapshot().selected;
    const bodyPage = selected?.body_page;
    const next = bodyPage?.next_offset;
    if (!page.connected() || !selected || !bodyPage || next == null || bodyRequest) return;
    const token = (bodyRequest = Symbol());
    const revision = readerRevision;
    workspace.bodyLoading(true);
    try {
      const chunk = await call<MessageDetail | null>("get_message", {
        id: selected.id,
        offset: next,
        max_chars: 32000,
        if_version: bodyPage.version,
      });
      if (!currentSelection(revision, selected.id)) return;
      if (!chunk || !workspace.appendBody(chunk))
        throw new Error("正文已变化，请重新打开邮件后继续阅读。");
    } catch (error) {
      if (currentSelection(revision, selected.id))
        showBanner(`无法继续读取正文：${errorText(error)}`);
    } finally {
      if (bodyRequest === token) {
        bodyRequest = null;
        if (currentSelection(revision, selected.id)) workspace.bodyLoading(false);
      }
    }
  }

  function pendingSeenText() {
    return describeOperation("pending", profile.online).description;
  }

  function updateSeenButton() {
    const selected = workspace.snapshot().selected;
    if (!selected) return;
    workspace.readerControls({
      uncertain: seenSubmitter.uncertain(selected.id),
      seenDisabled: !page.connected() || service.readOnly || Boolean(pendingCommand),
    });
  }

  async function updateOperation() {
    if (!page.alive() || !page.connected() || !pendingCommand || operationPoll) return;
    const poll = (operationPoll = Symbol());
    const revision = readerRevision;
    const command = pendingCommand;
    const entryId = workspace.snapshot().selected?.id;
    if (!entryId) {
      operationPoll = null;
      return;
    }
    try {
      const operation = await call<SeenOperation | null>("get_operation", { command_id: command });
      if (
        !page.alive() ||
        !page.connected() ||
        revision !== readerRevision ||
        !operation ||
        pendingCommand !== command ||
        workspace.snapshot().selected?.id !== entryId
      )
        return;
      if (operation.command_id !== command) throw new Error("已读操作回执不匹配");
      if (operation.status === "remote_confirmed") {
        workspace.readerControls({
          operation: describeOperation(operation.status, profile.online).description,
        });
        pendingCommand = null;
        const read = workspace.readRequest();
        const refreshed = await call<MessageDetail | null>("get_message", { id: entryId });
        if (!currentSelection(revision, entryId)) return;
        workspace.refreshSelected(refreshed, read);
        await loadMessages();
        if (!currentSelection(revision, entryId)) return;
        updateSeenButton();
      } else if (operation.status === "conflict") {
        workspace.readerControls({
          operation: describeOperation(operation.status, profile.online).description,
        });
        pendingCommand = null;
        await loadMessages();
        if (!currentSelection(revision, entryId)) return;
        updateSeenButton();
      } else {
        workspace.readerControls({
          operation: describeOperation(operation.status, profile.online).description,
        });
      }
    } catch (error) {
      if (revision === readerRevision) showBanner(`无法查询操作状态：${errorText(error)}`);
    } finally {
      if (operationPoll === poll) operationPoll = null;
    }
  }

  let refreshingStatus = false;
  async function refreshStatus() {
    if (!page.alive() || !page.connected() || refreshingStatus) return;
    if (!profile.account_id || !profile.mailbox) {
      publishService({
        sync: {
          ...service.sync,
          summary: profile.setup_blocked ? "配置覆盖不可用 · 离线" : "尚未配置邮箱",
          phase: "offline",
          guidance: profile.setup_blocked
            ? "请修正或移除 HEED_IMAP_CONFIG 后重新启动。当前仅查看本地缓存，首次设置已禁用。"
            : "配置邮箱后可查看同步状态。",
        },
      });
      return;
    }
    refreshingStatus = true;
    try {
      const status = await call<SyncStatus | null>("get_sync_status", {
        account_id: profile.account_id,
        mailbox: profile.mailbox,
      });
      if (!page.alive() || !page.connected()) return;
      publishService({
        sync: describeSync(status, profile.online, formatDate, profile.credential_error),
      });
      if (status?.phase === "idle" && status.last_success_at !== displayedSyncAt) {
        const beforeSeq = listLoadedSeq;
        await loadMessages();
        if (listLoadedSeq > beforeSeq && page.alive() && page.connected()) {
          displayedSyncAt = status.last_success_at;
        }
      }
    } catch (error) {
      if (!page.alive() || !page.connected()) return;
      publishService({ sync: { ...service.sync, summary: "无法取得同步状态", phase: "error" } });
      showBanner(`无法取得同步状态：${errorText(error)}`);
    } finally {
      refreshingStatus = false;
    }
  }

  async function requestSync() {
    if (
      !page.alive() ||
      !page.connected() ||
      !profile.online ||
      service.readOnly ||
      service.syncBusy
    )
      return;
    publishService({ syncBusy: true });
    try {
      await call("sync_now");
      if (page.alive() && page.connected())
        publishService({ sync: { ...service.sync, summary: "已请求同步" } });
    } catch (error) {
      showBanner(`同步请求未确认：${errorText(error)}`);
    } finally {
      if (page.connected()) publishService({ syncBusy: false });
    }
  }
  async function markSeen() {
    const selected = workspace.snapshot().selected;
    if (
      !page.alive() ||
      !page.connected() ||
      service.readOnly ||
      !selected ||
      pendingCommand ||
      workspace.snapshot().reader.seenDisabled
    )
      return;
    workspace.readerControls({ seenDisabled: true });
    const revision = readerRevision;
    const id = selected.id;
    const seen = !isSeen(selected);
    try {
      const operation = await seenSubmitter.submit(id, seen, () => currentSelection(revision, id));
      if (!currentSelection(revision, id)) return;
      pendingCommand = operation.command_id;
      workspace.readerControls({ operation: pendingSeenText(), seenDisabled: true });
      const read = workspace.readRequest();
      const refreshed = await call<MessageDetail | null>("get_message", { id });
      if (!currentSelection(revision, id)) return;
      workspace.refreshSelected(refreshed, read);
      await loadMessages();
      if (!currentSelection(revision, id)) return;
      await updateOperation();
    } catch (error) {
      if (revision === readerRevision) {
        showBanner(`已读操作尚未确认。重试会先核对原操作：${errorText(error)}`);
        updateSeenButton();
      }
    }
  }

  function invalidateReader() {
    readerRevision++;
    bodyRequest = null;
    operationPoll = null;
    loadReader.cancel();
  }
  page.onDisconnect(() => {
    invalidateReader();
    workspace.disconnect();
    publishService({
      connected: false,
      canSync: false,
      syncBusy: false,
      sync: {
        ...service.sync,
        summary: "核心连接中断",
        phase: "error",
        errorLabel: "错误代码",
        lastSuccess: "无法取得当前状态",
        lastError: "无法取得当前状态",
        error: "无法取得当前状态",
        nextAttempt: "无法取得当前状态",
        guidance: "本地邮件服务已断开，请使用重新打开 Heed 恢复。",
      },
    });
  });
  page.own(() => {
    workspace.dispose();
    invalidateReader();
  });

  function tick() {
    if (page.connected()) {
      void refreshStatus();
      void updateOperation();
    }
  }
  async function start() {
    try {
      const info = await ports.profile();
      if (!page.connected()) return;
      profile = Object.freeze({
        account_id: info.account_id,
        mailbox: info.mailbox,
        online: info.online,
        setup_blocked: info.setup_blocked,
        credential_error: info.credential_error ?? null,
      });
      const hello = await call<CoreMethods["hello"]["result"]>("hello");
      const capabilities = Object.freeze(checkedCapabilities(hello));
      const readOnly = hello.read_only === true;
      const coreVersion =
        hello && typeof hello === "object"
          ? "build" in hello &&
            hello.build &&
            typeof hello.build === "object" &&
            "display" in hello.build &&
            typeof hello.build.display === "string"
            ? hello.build.display
            : "core_version" in hello && typeof hello.core_version === "string"
              ? hello.core_version
              : null
          : null;
      localSearch = capabilities.includes("search_local");
      hasListMailboxes = capabilities.includes("list_mailboxes");
      if (!page.connected()) return;
      ports.ready(profile, capabilities);
      workspace.setMailbox(profile.mailbox ?? "本地邮箱");
      publishService({
        canSync: profile.online && !readOnly,
        configured: Boolean(profile.account_id),
        readOnly,
        coreVersion,
      });
      if (!profile.account_id && !profile.setup_blocked) {
        await refreshStatus();
        return;
      }
      if (profile.setup_blocked)
        showBanner(
          "外置配置无法读取。请修正或移除 HEED_IMAP_CONFIG 后重新启动；当前仅查看本地邮件，无法在此创建账号。",
        );
      await loadMessages();
      await refreshMailboxes();
      await refreshStatus();
      if (!page.connected()) return;
      page.own(ports.every(tick, 5000));
    } catch (error) {
      if (!page.connected()) return;
      ports.startupFailed();
      showBanner(`无法启动邮件界面：${errorText(error)}`);
    }
  }
  return {
    snapshot: workspace.snapshot,
    query: workspace.query,
    service: () => service,
    start() {
      if (!page.connected()) return Promise.resolve();
      return (starting ??= start());
    },
    search(query: string) {
      if (!page.connected()) return Promise.resolve();
      workspace.search(query);
      return loadMessages();
    },
    loadMore: () => loadMessages(true),
    open: openMessage,
    loadMoreBody,
    markSeen,
    requestSync,
    uncertain: (id: string) => seenSubmitter.uncertain(id),
    mailboxes: () => mailboxes,
    selectedMailbox: () => selectedMailbox,
    selectMailbox,
    refreshMailboxes,
  };
}
