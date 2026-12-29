import "@fontsource-variable/geist";
import { mountCommandPalette, type CommandItem } from "./command-palette";
import { mountDialogsRoot, type SetupFormValues } from "./dialogs-root";
import { mountIntelligencePanel } from "./intelligence-panel";
import { mountMailboxRail } from "./mailbox-rail";
import { mountStatusBar } from "./status-bar";
import { coreError, formatCoreError } from "./core-errors";
import { invoke } from "@tauri-apps/api/core";
import { relaunch } from "@tauri-apps/plugin-process";
import "./style.css";
import { mountAppShell, type ShellState } from "./app-shell";
import { mountMailList, type MessageSummary } from "./mail-list";
import { mountMailReader } from "./mail-reader";
import type { MailWorkspaceSnapshot } from "./mail-workspace";
import { createMailController } from "./mail-controller";
import { createShownTracker } from "./shown-tracker";
import { createAccountSetupFlow } from "./account-setup-flow";
import { createPageLifecycle } from "./page-lifecycle";
import { createPasswordFlow } from "./password-flow";
import { createMaintenanceFlow, type MaintenanceState } from "./maintenance-flow";
import { maintenanceCapabilities } from "./maintenance-capabilities";
import { createCoreRecovery } from "./core-recovery";
import {
  resolveShortcut,
  adjacentMessage,
  restoredMessage,
  canMarkUnread,
} from "./keyboard-shortcuts";
import {
  createThemeController,
  observeSystemTheme,
  themeStorageKey,
  type ThemeState,
} from "./theme";
import { describeUpdateStatus, type UpdateStatus } from "./update-state";

const page = createPageLifecycle();
const nativeListeners = new AbortController();
page.own(() => nativeListeners.abort());
function listen<K extends keyof (HTMLElementEventMap & DocumentEventMap)>(
  target: EventTarget,
  type: K,
  listener: (event: (HTMLElementEventMap & DocumentEventMap)[K]) => void,
) {
  target.addEventListener(
    type,
    (event) => {
      if (page.alive()) listener(event as (HTMLElementEventMap & DocumentEventMap)[K]);
    },
    { signal: nativeListeners.signal },
  );
}
window.addEventListener("pagehide", () => page.dispose(), {
  once: true,
  signal: nativeListeners.signal,
});
const systemTheme = observeSystemTheme((query) => window.matchMedia(query));
let renderShellTheme: (state: ThemeState) => void = () => {};
function renderTheme(state: ThemeState) {
  document.documentElement.dataset.theme = state.theme;
  renderShellTheme(state);
}
const theme = createThemeController({
  read: () => localStorage.getItem(themeStorageKey),
  write: (value) => localStorage.setItem(themeStorageKey, value),
  ...systemTheme,
  render: renderTheme,
  // Native theme sync stays disabled until DECISIONS/resolved/dark-mode.md B1/B2.
});
page.own(() => theme.dispose());

const app = document.querySelector<HTMLDivElement>("#app");
if (!app) throw new Error("missing #app root element");
app.innerHTML = `
  <div id="app-shell-root" class="app-shell heed-components"></div>
  <main id="workspace" class="workspace">
    <aside id="mailbox-rail-root" class="mailbox-rail heed-components" hidden></aside>
    <section id="mail-list-root" class="list-pane heed-components" aria-label="邮件列表"></section>
    <div
      id="workspace-splitter"
      class="workspace-splitter"
      role="separator"
      aria-orientation="vertical"
      aria-label="调整列表与阅读区宽度"
      tabindex="0"
    ></div>
    <section id="mail-reader-root" class="reader-pane heed-components" aria-label="邮件阅读"></section>
  </main>
  <div id="status-bar-root" class="status-bar-host heed-components"></div>
  <div id="dialogs-root" class="heed-components"></div>
  <div id="banner" class="banner" role="alert" hidden></div>
`;

const element = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const workspaceEl = element<HTMLElement>("workspace");
const splitterEl = element<HTMLElement>("workspace-splitter");
const listWidthStorageKey = "heed.listPaneWidth";
function clampListWidth(width: number) {
  return Math.max(260, Math.min(520, Math.round(width)));
}
function applyListWidth(width: number, persist = false) {
  const clamped = clampListWidth(width);
  workspaceEl.style.setProperty("--list-pane-width", `${clamped}px`);
  if (persist) {
    try {
      localStorage.setItem(listWidthStorageKey, String(clamped));
    } catch {
      // Ignore storage quota or private-mode errors.
    }
  }
}
try {
  const savedWidth = Number(localStorage.getItem(listWidthStorageKey));
  if (Number.isFinite(savedWidth) && savedWidth > 0) applyListWidth(savedWidth);
} catch {
  // Ignore storage access errors.
}
let draggingSplitter = false;
let dragStartX = 0;
let dragStartWidth = 350;
listen(splitterEl, "pointerdown", (event) => {
  if (event.button !== 0) return;
  draggingSplitter = true;
  dragStartX = event.clientX;
  dragStartWidth = element("mail-list-root").getBoundingClientRect().width;
  splitterEl.setPointerCapture(event.pointerId);
  splitterEl.dataset.dragging = "true";
  document.body.style.cursor = "col-resize";
});
listen(splitterEl, "pointermove", (event) => {
  if (!draggingSplitter) return;
  applyListWidth(dragStartWidth + (event.clientX - dragStartX));
});
function stopSplitterDrag() {
  if (!draggingSplitter) return;
  draggingSplitter = false;
  delete splitterEl.dataset.dragging;
  document.body.style.cursor = "";
  applyListWidth(element("mail-list-root").getBoundingClientRect().width, true);
}
listen(splitterEl, "pointerup", stopSplitterDrag);
listen(splitterEl, "pointercancel", stopSplitterDrag);
listen(splitterEl, "keydown", (event) => {
  const step = event.shiftKey ? 40 : 16;
  if (event.key === "ArrowLeft") {
    event.preventDefault();
    applyListWidth(element("mail-list-root").getBoundingClientRect().width - step, true);
  } else if (event.key === "ArrowRight") {
    event.preventDefault();
    applyListWidth(element("mail-list-root").getBoundingClientRect().width + step, true);
  }
});

const intelligence = mountIntelligencePanel(app, (method, params) => rpc(method, params));
page.own(() => intelligence.dispose());
const commandPalette = mountCommandPalette(app, (): readonly CommandItem[] => {
  const items: CommandItem[] = [
    {
      id: "sync",
      group: "常用操作",
      label: "立即同步邮件",
      keywords: "sync refresh fetch 刷新",
      disabled:
        !shellState.canSync ||
        !shellState.connected ||
        Boolean(shellState.readOnly) ||
        shellState.syncBusy,
      run: () => void mail.requestSync(),
    },
    {
      id: "intelligence",
      group: "常用操作",
      label: "本地全文与语义搜索",
      keywords: "search semantic ai model 附件",
      disabled: !shellState.configured,
      run: () => intelligence.open(),
    },
    {
      id: "sidebar",
      group: "常用操作",
      label: shellState.sidebarOpen ? "隐藏邮箱侧栏" : "显示邮箱侧栏",
      keywords: "sidebar rail folder 导航",
      shortcut: "[",
      disabled: !(shellState.mailboxes && shellState.mailboxes.length > 0),
      run: () => patchShell({ sidebarOpen: !shellState.sidebarOpen }),
    },
    {
      id: "maintenance",
      group: "常用操作",
      label: "数据维护与备份",
      keywords: "backup export prune 诊断",
      run: openMaintenance,
    },
    {
      id: "password",
      group: "常用操作",
      label: "更新登录密码",
      keywords: "password keychain 钥匙串",
      disabled: !shellState.configured,
      run: openPassword,
    },
    {
      id: "shortcuts",
      group: "常用操作",
      label: "查看键盘快捷键",
      keywords: "help keyboard 帮助",
      shortcut: "?",
      run: showShortcuts,
    },
  ];
  if (shellState.mailboxes && shellState.mailboxes.length > 0) {
    items.push({
      id: "mailbox:all",
      group: "切换邮箱",
      label: "全部邮箱",
      keywords: "all inbox folder",
      run: () => selectMailboxKey(""),
    });
    for (const box of shellState.mailboxes) {
      const key = `${box.account_id}\0${box.mailbox}`;
      items.push({
        id: `mailbox:${key}`,
        group: "切换邮箱",
        label: box.mailbox,
        keywords: `${box.account_id} folder mailbox`,
        badge: box.unread_count > 0 ? String(box.unread_count) : undefined,
        run: () => selectMailboxKey(key),
      });
    }
  }
  items.push(
    {
      id: "theme:system",
      group: "外观",
      label: "外观：跟随系统",
      keywords: "theme appearance auto",
      badge: shellState.theme.preference === "system" ? "当前" : undefined,
      run: () => void theme.setPreference("system"),
    },
    {
      id: "theme:light",
      group: "外观",
      label: "外观：浅色模式",
      keywords: "theme light day",
      badge: shellState.theme.preference === "light" ? "当前" : undefined,
      run: () => void theme.setPreference("light"),
    },
    {
      id: "theme:dark",
      group: "外观",
      label: "外观：深色模式",
      keywords: "theme dark night",
      badge: shellState.theme.preference === "dark" ? "当前" : undefined,
      run: () => void theme.setPreference("dark"),
    },
  );
  return items;
});
page.own(() => commandPalette.dispose());
let coreCapabilities: readonly string[] = [];
let activeAccountId: string | null = null;
const mail = createMailController(page, {
  profile: () => invoke("profile_info"),
  rpc,
  newCommandId: () => crypto.randomUUID(),
  formatDate,
  commit: renderWorkspace,
  service: (state) => patchShell(state),
  ready(profile, capabilities) {
    coreCapabilities = capabilities;
    activeAccountId = profile.account_id ?? null;
    intelligence.capabilities(capabilities);
    maintenance = maintenanceCapabilities(capabilities);
    maintenanceMessage = maintenance.message;
    renderMaintenance();
    if (!profile.account_id && !profile.setup_blocked) {
      element<HTMLElement>("workspace").hidden = true;
      element<HTMLElement>("status-bar-root").hidden = true;
      dialogs.patch({ setupVisible: true });
    }
  },
  startupFailed() {
    coreCapabilities = [];
    activeAccountId = null;
    intelligence.capabilities([]);
    maintenance = maintenanceCapabilities([]);
    maintenanceMessage = "无法确认邮件核心能力，维护操作已禁用。请检查启动错误并重新打开 Heed。";
    renderMaintenance();
  },
  banner: showBanner,
  clearBanner,
  mailboxes(items) {
    patchShell({ mailboxes: items });
  },
  opened(id, keyboard) {
    // The controller confirms the current completed read; DOM ownership decides
    // whether its initiating row still owns focus after navigation/search.
    if (focusedMessage() !== id) return;
    const body = element("reader-body");
    if (keyboard) body.focus({ preventScroll: true });
    if (window.matchMedia("(max-width: 719px)").matches)
      body.scrollIntoView({ block: "start", inline: "nearest" });
  },
  every(callback, delay) {
    const poll = window.setInterval(callback, delay);
    return () => window.clearInterval(poll);
  },
});
let shellState: ShellState = {
  ...mail.service(),
  theme: theme.state(),
  recoveryBusy: false,
  recoveryText: "本地邮件服务已断开。已显示的正文保留；请重新打开 Heed 恢复操作。",
  mailboxes: [],
  selectedMailboxKey: "",
  sidebarOpen: true,
};
function selectMailboxKey(key: string) {
  patchShell({ selectedMailboxKey: key });
  if (!key) {
    void mail.selectMailbox(null);
    return;
  }
  const sep = key.indexOf("\0");
  if (sep >= 0) {
    void mail.selectMailbox({
      account_id: key.slice(0, sep),
      mailbox: key.slice(sep + 1),
    });
  }
}
const shell = mountAppShell(
  element("app-shell-root"),
  {
    theme: (value) => {
      void theme.setPreference(value);
    },
    sync: () => {
      void mail.requestSync();
    },
    maintenance: openMaintenance,
    intelligence: () => intelligence.open(),
    commandPalette: () => commandPalette.open(),
    password: () => openPassword(),
    restart: () => {
      void restartCore();
    },
    selectMailbox: selectMailboxKey,
    toggleSidebar: () => {
      patchShell({ sidebarOpen: !shellState.sidebarOpen });
    },
  },
  shellState,
);
const mailboxRail = mountMailboxRail(
  element("mailbox-rail-root"),
  {
    open: Boolean(shellState.sidebarOpen),
    mailboxes: shellState.mailboxes ?? [],
    selectedKey: shellState.selectedMailboxKey ?? "",
  },
  (key) => {
    mailboxRail.update({ selectedViewId: "" });
    selectMailboxKey(key);
  },
  (view) => {
    mailboxRail.update({ selectedViewId: view.id });
    void mail.search(view.query);
  },
);
page.own(() => mailboxRail.dispose());
const statusBar = mountStatusBar(
  element("status-bar-root"),
  {
    sync: shellState.sync,
    readOnly: Boolean(shellState.readOnly),
    coreVersion: shellState.coreVersion ?? null,
    updateStatus: shellState.updateStatus ?? "",
  },
  {
    onSync: () => {
      void mail.requestSync();
    },
    onShortcuts: () => showShortcuts(),
  },
);
page.own(() => statusBar.dispose());
function patchShell(patch: Partial<ShellState>) {
  if (!page.alive()) return;
  shellState = { ...shellState, ...patch };
  shell.update(shellState);
  mailboxRail.update({
    open: Boolean(shellState.sidebarOpen),
    mailboxes: shellState.mailboxes ?? [],
    selectedKey: shellState.selectedMailboxKey ?? "",
  });
  statusBar.update({
    sync: shellState.sync,
    readOnly: Boolean(shellState.readOnly),
    coreVersion: shellState.coreVersion ?? null,
    updateStatus: shellState.updateStatus ?? "",
  });
}
renderShellTheme = (state) => patchShell({ theme: state });
renderTheme(theme.state());
const mailList = mountMailList(
  element("mail-list-root"),
  {
    search(value) {
      void mail.search(value);
    },
    more() {
      void mail.loadMore();
    },
    open(id, keyboard) {
      void mail.open(id, keyboard);
    },
    shortcuts: showShortcuts,
  },
  mail.snapshot().list,
);
const list = element<HTMLDivElement>("message-list");
const mailReader = mountMailReader(
  element("mail-reader-root"),
  () => {
    void mail.markSeen();
  },
  mail.snapshot().reader,
  () => {
    void mail.loadMoreBody();
  },
  (method, params) => rpc(method, params),
  (method) => coreCapabilities.includes(method),
  (id) => {
    void mail.open(id);
  },
  () => activeAccountId,
);
const reader = element<HTMLElement>("reader");
const searchInput = element<HTMLInputElement>("search-input");
const seenButton = element<HTMLButtonElement>("seen-button");
const banner = element<HTMLDivElement>("banner");

async function rpc<T>(
  method: string,
  params: Record<string, unknown> = {},
  current: () => boolean = () => true,
): Promise<T> {
  if (!page.alive() || !page.connected()) throw new Error("本地邮件服务不可用");
  try {
    return await invoke<T>("core_rpc", { method, params });
  } catch (error) {
    if (current()) await checkCoreConnection();
    throw coreError(error);
  }
}

async function checkCoreConnection() {
  if (!page.alive() || !page.connected()) return;
  const available = await invoke<boolean>("core_available").catch(() => false);
  if (!page.alive() || available || !page.connected()) return;
  page.disconnect();
  banner.hidden = true;
  maintenanceMessage = "本地邮件服务不可用，重新打开 Heed 后可继续维护。";
  renderMaintenance();
}
const restartCore = createCoreRecovery({
  active: page.alive,
  restart: relaunch,
  status(message, busy) {
    patchShell({ recoveryText: message, recoveryBusy: busy });
  },
});

function errorText(error: unknown): string {
  return formatCoreError(error);
}

function showBanner(message: string) {
  if (!page.alive() || !page.connected()) return;
  banner.textContent = message;
  banner.hidden = false;
}

function clearBanner() {
  banner.hidden = true;
  banner.textContent = "";
}

function formatDate(seconds: number): string {
  return new Date(seconds * 1000).toLocaleString("zh-CN", {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

function isSeen(message: MessageSummary): boolean {
  return message.flags.some((flag) => flag.toLowerCase() === "\\seen");
}

let shownWarning = false;
const shownTracker = createShownTracker({
  active: () => document.visibilityState === "visible" && document.hasFocus(),
  record: (id) => rpc("record_interaction", { entry_id: id, kind: "shown" }),
  failed() {
    if (!shownWarning) {
      shownWarning = true;
      showBanner("部分显示事件未能确认保存，邮件阅读不受影响。");
    }
  },
  observe: (callback) => new IntersectionObserver(callback, { threshold: [0, 0.5] }),
  schedule: (callback, delay) => window.setTimeout(callback, delay),
  cancel: (handle) => window.clearTimeout(handle as number),
});
const refreshShown = () => shownTracker.refresh();
listen(document, "visibilitychange", refreshShown);
listen(window, "focus", refreshShown);
listen(window, "blur", refreshShown);
page.own(() => {
  document.removeEventListener("visibilitychange", refreshShown);
  window.removeEventListener("focus", refreshShown);
  window.removeEventListener("blur", refreshShown);
  shownTracker.dispose();
  mailList.dispose();
  shell.dispose();
  mailReader.dispose();
});

function renderWorkspace(next: MailWorkspaceSnapshot, previous: MailWorkspaceSnapshot) {
  if (!page.alive()) return;
  const listChanged = next.list !== previous.list;
  const previousRows = listChanged
    ? [...list.querySelectorAll<HTMLButtonElement>(".message-row")]
    : [];
  const focused = previousRows.find((row) => row === document.activeElement);
  if (listChanged) {
    shownTracker.replace([]);
    mailList.update(next.list);
  }
  if (next.reader !== previous.reader) mailReader.update(next.reader);
  // Both synchronous view commits precede DOM effects. Reader-only controls do
  // not reset list dwell or focus. No deferred callback sees mixed projections.
  if (listChanged && next.list.available)
    shownTracker.replace(
      [...list.querySelectorAll<HTMLButtonElement>(".message-row")].flatMap((row) => {
        const messageId = row.dataset.messageId;
        return messageId ? [{ element: row, id: messageId }] : [];
      }),
    );
  const focusedId = focused?.dataset.messageId;
  if (focused && !focused.isConnected && focusedId) {
    focusMessage(
      restoredMessage(
        next.list.messages.map(({ id }) => id),
        focusedId,
        previousRows.indexOf(focused),
      ),
    );
  }
}

function focusedMessage() {
  return document.activeElement instanceof HTMLElement
    ? (document.activeElement.dataset.messageId ?? null)
    : null;
}

function focusMessage(id: string | null) {
  if (!page.alive()) return;
  const row = [...list.querySelectorAll<HTMLButtonElement>(".message-row")].find(
    (item) => item.dataset.messageId === id,
  );
  if (row && !row.disabled) {
    row.focus({ preventScroll: true });
    row.scrollIntoView({ block: "nearest" });
  } else list.focus();
}

let maintenance = maintenanceCapabilities([]);
let maintenanceMessage = "正在检查邮件核心支持的功能…";
let runtimeStatusLoading = false;
let pendingSetupValues: SetupFormValues | null = null;
let pendingReplacementPassword = "";
let shortcutReturnFocus: HTMLElement | null = null;
let shortcutReturnMessage: string | null = null;

function isAnyModalOpen() {
  return Boolean(
    document.querySelector('dialog[open], [data-slot="dialog-content"][data-state="open"]'),
  );
}

const maintenanceFlow = createMaintenanceFlow(page, {
  allowed: (kind) => maintenance[kind],
  exportEvents: () => invoke("export_events"),
  backup: (current) => rpc("backup_database", {}, current),
  prune: (days, dryRun, current) =>
    rpc("prune_shown_events", { keep_days: days, dry_run: dryRun }, current),
  exportFailed: checkCoreConnection,
  changed: renderMaintenance,
});

const passwordFlow = createPasswordFlow(page, {
  save: () => invoke("update_password", { password: pendingReplacementPassword }),
  restart: relaunch,
  clearPassword() {
    pendingReplacementPassword = "";
  },
  changed(state) {
    dialogs.patch({ passwordBusy: state.busy, passwordMessage: state.message });
  },
});

const submitAccountSetup = createAccountSetupFlow({
  active: page.alive,
  async save() {
    if (!pendingSetupValues) throw new Error("missing setup values");
    await invoke("configure_account", { setup: pendingSetupValues });
  },
  restart: relaunch,
  clearPassword() {
    if (pendingSetupValues) pendingSetupValues.password = "";
  },
  busy(value) {
    dialogs.patch({ setupBusy: value });
  },
  saved() {
    dialogs.patch({ setupSaved: true });
  },
  status(text) {
    dialogs.patch({ setupMessage: text });
  },
  saveError(error) {
    dialogs.patch({ setupMessage: `无法保存账号：${errorText(error)}` });
  },
});

page.own(() => {
  pendingSetupValues = null;
  pendingReplacementPassword = "";
});

const dialogs = mountDialogsRoot(
  element("dialogs-root"),
  {
    setupVisible: false,
    setupBusy: false,
    setupSaved: false,
    setupMessage: "",
    shortcutsOpen: false,
    maintenanceOpen: false,
    maintenanceConnected: page.connected(),
    maintenanceCapabilities: maintenance,
    maintenanceMessage,
    maintenance: maintenanceFlow.state(),
    runtimeStatusMessage: "展开时按需读取本地核心状态与计时摘要。",
    runtimeStatusLoading: false,
    passwordOpen: false,
    passwordBusy: false,
    passwordMessage: "",
  },
  {
    onSetupSubmit(values) {
      pendingSetupValues = values;
      void submitAccountSetup();
    },
    onShortcutsClose() {
      dialogs.patch({ shortcutsOpen: false });
      if (shortcutReturnMessage) focusMessage(shortcutReturnMessage);
      else if (shortcutReturnFocus?.isConnected) shortcutReturnFocus.focus();
    },
    onMaintenanceClose() {
      maintenanceFlow.close();
      dialogs.patch({ maintenanceOpen: false });
    },
    onBackupStart() {
      void maintenanceFlow.backup();
    },
    onExportStart() {
      void maintenanceFlow.exportEvents();
    },
    onRetentionInput() {
      maintenanceFlow.invalidate();
    },
    onRetentionPreview(days) {
      void maintenanceFlow.prune(days);
    },
    onRetentionApply(days) {
      void maintenanceFlow.prune(days, true);
    },
    onRuntimeStatusOpen() {
      void loadRuntimeStatus();
    },
    onRuntimeStatusRefresh() {
      void loadRuntimeStatus();
    },
    onPasswordClose() {
      if (!passwordFlow.busy()) {
        passwordFlow.close();
        dialogs.patch({ passwordOpen: false });
      }
    },
    onPasswordSubmit(password) {
      pendingReplacementPassword = password;
      void passwordFlow.submit();
    },
  },
);
page.own(() => dialogs.dispose());

function renderMaintenance(state: MaintenanceState = maintenanceFlow.state()) {
  if (!page.alive()) return;
  dialogs.patch({
    maintenanceConnected: page.connected(),
    maintenanceCapabilities: maintenance,
    maintenanceMessage,
    maintenance: state,
  });
}

function openMaintenance() {
  if (maintenanceFlow.open()) dialogs.patch({ maintenanceOpen: true });
}

function openPassword() {
  if (passwordFlow.open()) dialogs.patch({ passwordOpen: true });
}

function showShortcuts() {
  if (!page.alive() || isAnyModalOpen()) return;
  shortcutReturnFocus =
    document.activeElement instanceof HTMLElement ? document.activeElement : null;
  shortcutReturnMessage = focusedMessage();
  dialogs.patch({ shortcutsOpen: true });
}

async function loadRuntimeStatus() {
  if (!page.alive() || !page.connected() || runtimeStatusLoading) return;
  if (!coreCapabilities.includes("get_runtime_status")) {
    dialogs.patch({ runtimeStatusMessage: "当前邮件核心不支持运行诊断。" });
    return;
  }
  runtimeStatusLoading = true;
  dialogs.patch({ runtimeStatusLoading: true, runtimeStatusMessage: "正在读取运行诊断…" });
  try {
    const status = await rpc<{
      health?: "healthy" | "degraded" | "broken";
      anomalies?: Array<{ code: string; severity: "warning" | "error"; message: string }>;
      read_only?: boolean;
      pdf_available?: boolean;
      sandbox_mode?: string;
      storage: {
        sqlite_allocated_bytes: number;
        jobs: Array<{ kind: string; status: string; count: number }>;
      };
      timings: {
        samples: Record<string, { count: number }>;
      };
      layout?: { blobs_bytes: number; blobs_files: number; index_db_bytes: number };
    }>("get_runtime_status", {});
    let indexSummary = "";
    if (coreCapabilities.includes("get_index_status")) {
      try {
        const indexStatus = await rpc<{
          metadata_indexed: number;
          bodies_missing: number;
        }>("get_index_status", {});
        indexSummary = ` · metadata_indexed=${indexStatus.metadata_indexed} · bodies_missing=${indexStatus.bodies_missing}`;
        if (indexStatus.bodies_missing > 0) {
          indexSummary += " · 可运行 heed backfill-bodies 补齐正文以支持全文搜索";
        }
      } catch {
        // Keep runtime diagnostics visible even if index status lookup fails.
      }
    }
    if (!page.alive()) return;
    const jobCount = status.storage.jobs.reduce((sum, job) => sum + job.count, 0);
    const samples = Object.entries(status.timings.samples)
      .map(([name, sample]) => `${name}=${sample.count}`)
      .join(", ");
    const layout = status.layout
      ? ` · blobs=${status.layout.blobs_bytes}B(${status.layout.blobs_files}) · index_db=${status.layout.index_db_bytes}B`
      : "";
    const sandbox = status.sandbox_mode ? ` · sandbox: ${status.sandbox_mode}` : "";
    const anomalyCount = status.anomalies?.length ?? 0;
    const verdict = status.health
      ? status.health === "healthy"
        ? "healthy"
        : `${status.health} (${anomalyCount})`
      : "";
    dialogs.patch({
      runtimeStatusMessage:
        (verdict ? `${verdict} · ` : "") +
        [
          `read_only=${status.read_only === true ? "true" : "false"}`,
          `pdf_available=${status.pdf_available === true ? "true" : "false"}`,
          `sqlite_allocated_bytes=${status.storage.sqlite_allocated_bytes}`,
          `jobs=${jobCount}`,
          samples ? `timings: ${samples}` : "timings: none",
        ].join(" · ") +
        indexSummary +
        layout +
        sandbox,
    });
  } catch (error) {
    if (!page.alive()) return;
    dialogs.patch({ runtimeStatusMessage: `无法读取运行诊断：${errorText(error)}` });
  } finally {
    runtimeStatusLoading = false;
    if (page.alive()) dialogs.patch({ runtimeStatusLoading: false });
  }
}
listen(document, "keydown", (event) => {
  if (!page.alive()) return;
  if (
    (event.metaKey || event.ctrlKey) &&
    !event.altKey &&
    event.key.toLowerCase() === "k" &&
    !event.isComposing
  ) {
    if (commandPalette.isOpen() || !isAnyModalOpen()) {
      event.preventDefault();
      commandPalette.toggle();
    }
    return;
  }
  const active = document.activeElement;
  const selected = mail.snapshot().selected;
  const messages = mail.snapshot().list.messages;
  const editable =
    active instanceof HTMLElement &&
    (active.isContentEditable ||
      Boolean(active.closest("input, textarea, select, [role=textbox]")));
  const action = resolveShortcut(event, {
    editable,
    search: active === searchInput,
    modal: isAnyModalOpen(),
    ready: page.connected(),
  });
  // Shell dismissal also works before account setup. Keep the shared modal,
  // composition and typing guards, and consume only this one Escape action.
  if (action === "back") {
    const closed = reader.contains(active)
      ? mailReader.closeDetails() || shell.closeSync()
      : shell.closeSync() || mailReader.closeDetails();
    if (closed) {
      event.preventDefault();
      return;
    }
  }
  if (dialogs.snapshot().setupVisible || !action) return;
  event.preventDefault();
  if (action === "help") showShortcuts();
  else if (action === "next" || action === "previous") {
    focusMessage(
      adjacentMessage(
        messages.map(({ id }) => id),
        focusedMessage() ?? mail.snapshot().selected?.id ?? null,
        action === "next" ? 1 : -1,
      ),
    );
  } else if (action === "search") {
    searchInput.focus();
    searchInput.select();
  } else if (action === "sidebar") {
    if (shellState.mailboxes && shellState.mailboxes.length > 0) {
      patchShell({ sidebarOpen: !shellState.sidebarOpen });
    }
  } else if (action === "reply") {
    const toggle = document.getElementById("reply-draft-toggle");
    if (toggle instanceof HTMLButtonElement && !toggle.disabled) {
      toggle.click();
      toggle.scrollIntoView({ block: "nearest" });
    }
  } else if (
    action === "unread" &&
    selected &&
    canMarkUnread({
      seen: isSeen(selected),
      sameTarget: !focusedMessage() || focusedMessage() === selected.id,
      busy: seenButton.disabled,
      uncertain: mail.uncertain(selected.id),
    })
  ) {
    // Reuse the normal action's guards, command identity and local/remote status.
    seenButton.click();
  } else if (action === "back") {
    if (page.connected() && (active === searchInput || mail.query())) {
      mailList.clearSearch();
      void mail.search("");
      focusMessage(mail.snapshot().selected?.id ?? messages[0]?.id ?? null);
    } else if (reader.contains(active)) focusMessage(mail.snapshot().selected?.id ?? null);
  }
});

void mail.start();
if (typeof invoke === "function") {
  void (async () => {
    try {
      const status = await invoke<UpdateStatus>("get_update_status");
      if (page.alive()) patchShell({ updateStatus: describeUpdateStatus(status) });
    } catch {
      // Non-Tauri preview builds do not register get_update_status.
    }
  })();
}
