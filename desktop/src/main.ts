import { mountIntelligencePanel } from "./intelligence-panel";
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
import { createSetupPort } from "./setup-port";
import { createAccountSetupFlow } from "./account-setup-flow";
import { createPageLifecycle } from "./page-lifecycle";
import { createPasswordFlow } from "./password-flow";
import { createMaintenanceFlow, type MaintenanceState } from "./maintenance-flow";
import { maintenanceCapabilities } from "./maintenance-capabilities";
import { createCoreRecovery } from "./core-recovery";
import {
  shortcuts,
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
    <section id="mail-list-root" class="list-pane heed-components" aria-label="邮件列表"></section>
    <section id="mail-reader-root" class="reader-pane heed-components" aria-label="邮件阅读"></section>
  </main>
  <section id="setup-pane" class="setup-pane" hidden>
    <div class="setup-card"><p class="eyebrow">开始使用</p><h1>连接你的邮箱</h1><p>填写 IMAP 读取设置。密码将保存在系统凭据管理器中。</p>
      <form id="setup-form" class="setup-form">
        <label>本地账号名称（可选）<input data-slot="input" name="account_id" type="text" placeholder="留空使用登录用户名" maxlength="256" aria-describedby="account-name-help" /></label>
        <p id="account-name-help" class="field-help">仅用于本机区分账号，不参与登录；留空使用登录用户名。</p>
        <label>IMAP 服务器<input data-slot="input" name="host" type="text" placeholder="imap.example.com" required maxlength="256" /></label>
        <div class="setup-pair"><label>端口<input data-slot="input" name="port" aria-describedby="port-help" type="number" value="993" min="1" max="65535" required /></label><label>连接方式<select data-slot="select" name="transport" aria-describedby="port-help"><option value="implicit_tls">TLS（993）</option><option value="start_tls">STARTTLS（143）</option><option value="local_plaintext">本机测试</option></select></label></div>
        <p id="port-help" class="field-help">默认端口随连接方式更新（本机测试为 143）。手动修改后会保留，请以服务商设置为准。</p>
        <label>登录用户名<input data-slot="input" name="username" type="text" required maxlength="256" /></label>
        <label>邮箱名称<input data-slot="input" name="mailbox" type="text" value="INBOX" required maxlength="256" /></label>
        <label>密码或应用专用密码<input data-slot="input" name="password" type="password" required autocomplete="new-password" /></label>
        <button data-slot="button" id="setup-submit" type="submit">保存并连接</button>
        <p id="setup-message" role="status"></p>
      </form>
    </div>
  </section>
  <dialog id="shortcuts-dialog" class="password-dialog maintenance-dialog" aria-labelledby="shortcuts-title" aria-describedby="shortcuts-note">
    <div class="maintenance-header"><h2 id="shortcuts-title">键盘快捷键</h2><button data-slot="button" id="shortcuts-close" class="quiet-button" type="button" autofocus>关闭</button></div>
    <div class="maintenance-content"><p id="shortcuts-note">输入文字或打开其他弹窗时，字母快捷键暂停。列表到底后可用“加载更多”继续；Tab 可访问其他按钮，正文获焦后可用方向键滚动。</p><dl id="shortcuts-list" class="shortcuts-list"></dl></div>
  </dialog>
  <dialog id="export-dialog" class="password-dialog maintenance-dialog" aria-labelledby="export-title">
    <div class="maintenance-header"><h2 id="export-title">数据维护</h2><button data-slot="button" id="export-close" class="quiet-button" type="button" autofocus>关闭</button></div>
    <div class="maintenance-content">
      <p id="maintenance-status" role="status">正在检查邮件核心支持的功能…</p>
      <details id="backup-section"><summary>数据库备份</summary><div class="setup-form">
        <p>保存本地邮件、事件和待处理操作；不包含账号配置和登录凭据。备份期间同步与邮件操作可能等待。</p>
        <button data-slot="button" id="backup-start" type="button">创建数据库备份</button>
        <p id="backup-message" role="status"></p>
        <label id="backup-path-label" hidden>备份文件位置<input data-slot="input" id="backup-path" type="text" readonly /></label>
      </div></details>
      <details id="event-export-section"><summary>导出事件</summary><div class="setup-form">
        <p>将本地交互记录保存为 JSON Lines 文件，包含事件时间、类型和本地邮件标识。</p>
        <button data-slot="button" id="export-start" type="button">保存到本地</button>
        <p id="export-message" role="status"></p>
        <label id="export-path-label" hidden>文件位置<input data-slot="input" id="export-path" type="text" readonly /></label>
      </div></details>
      <details id="retention-section"><summary>清理过期显示记录</summary><div class="setup-form">
        <p>仅清理列表显示记录（shown），保留打开记录、反馈与邮件。删除不可撤销，建议先导出；导出文件不会被清理。</p>
        <label>保留天数<input data-slot="input" id="retention-days" type="number" min="1" max="3650" step="1" value="90" /></label>
        <p id="retention-message" role="status"></p>
        <p>执行时会重新计算截止时间，实际删除数可能与预览不同。此操作不会启用自动清理。</p>
        <div class="sync-row"><button data-slot="button" id="retention-preview" type="button">预览</button><button data-slot="button" id="retention-apply" type="button" disabled>删除过期显示记录</button></div>
      </div></details>
      <details id="runtime-status-section"><summary>运行诊断（只读）</summary><div class="setup-form">
        <p id="runtime-status-message" role="status">展开时按需读取本地核心状态与计时摘要。</p>
        <button data-slot="button" id="runtime-status-refresh" type="button">刷新诊断</button>
      </div></details>
    </div>
  </dialog>
  <dialog id="password-dialog" class="password-dialog" aria-labelledby="password-title">
    <form id="password-form" class="setup-form">
      <h2 id="password-title">更新登录密码</h2>
      <p>为当前账号保存密码或应用专用密码，然后重新启动连接。密码仅存入系统凭据库。</p>
      <label>新密码<input data-slot="input" id="replacement-password" type="password" required autocomplete="new-password" /></label>
      <p id="password-message" role="status"></p>
      <div class="sync-row"><button data-slot="button" id="password-cancel" type="button" class="quiet-button">取消</button><button data-slot="button" id="password-submit" type="submit">保存并重新连接</button></div>
    </form>
  </dialog>
  <div id="banner" class="banner" role="alert" hidden></div>
`;

const element = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const intelligence = mountIntelligencePanel(app, (method, params) => rpc(method, params));
page.own(() => intelligence.dispose());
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
      setupPane.hidden = false;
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
};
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
    password: () => openPassword(),
    restart: () => {
      void restartCore();
    },
    selectMailbox: (key) => {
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
    },
  },
  shellState,
);
function patchShell(patch: Partial<ShellState>) {
  if (!page.alive()) return;
  shellState = { ...shellState, ...patch };
  shell.update(shellState);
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
const setupPane = element<HTMLElement>("setup-pane");
const setupForm = element<HTMLFormElement>("setup-form");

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

const exportDialog = element<HTMLDialogElement>("export-dialog");
const exportStart = element<HTMLButtonElement>("export-start");
const exportMessage = element<HTMLParagraphElement>("export-message");
const exportPath = element<HTMLInputElement>("export-path");
let maintenance = maintenanceCapabilities([]);
let maintenanceMessage = "正在检查邮件核心支持的功能…";
const backupStart = element<HTMLButtonElement>("backup-start");
const backupPath = element<HTMLInputElement>("backup-path");
const retentionDays = element<HTMLInputElement>("retention-days");
const retentionPreview = element<HTMLButtonElement>("retention-preview");
const retentionApply = element<HTMLButtonElement>("retention-apply");
function renderMaintenance(state: MaintenanceState = maintenanceFlow.state()) {
  if (!page.alive()) return;
  const busy = !page.connected() || state.busy;
  element("maintenance-status").textContent = maintenanceMessage;
  backupStart.disabled = busy || !maintenance.backup;
  exportStart.disabled = busy || !maintenance.exportEvents;
  retentionDays.disabled = busy || !maintenance.retention;
  retentionPreview.disabled = busy || !maintenance.retention;
  retentionApply.disabled =
    busy ||
    !maintenance.retention ||
    !state.retention.preview ||
    state.retention.preview.eligible === 0;
  element("retention-message").textContent = state.retention.message;
  exportMessage.textContent = state.exportMessage;
  exportPath.value = state.exportPath;
  element("export-path-label").hidden = !state.exportPath;
  element("backup-message").textContent = state.backupMessage;
  backupPath.value = state.backupPath;
  element("backup-path-label").hidden = !state.backupPath;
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
function openMaintenance() {
  if (maintenanceFlow.open()) exportDialog.showModal();
}
listen(retentionDays, "input", () => maintenanceFlow.invalidate());
listen(retentionPreview, "click", () => {
  void maintenanceFlow.prune(retentionDays.valueAsNumber);
});
listen(retentionApply, "click", () => {
  void maintenanceFlow.prune(retentionDays.valueAsNumber, true);
});
listen(exportDialog, "close", () => {
  if (!exportDialog.open) maintenanceFlow.close();
});
renderMaintenance();
listen(element<HTMLButtonElement>("export-close"), "click", () => {
  maintenanceFlow.close();
  exportDialog.close();
});
listen(exportDialog, "cancel", () => maintenanceFlow.close());
listen(exportPath, "click", () => exportPath.select());
listen(exportStart, "click", () => {
  void maintenanceFlow.exportEvents();
});
listen(backupPath, "click", () => backupPath.select());
const runtimeStatusSection = element<HTMLDetailsElement>("runtime-status-section");
const runtimeStatusMessage = element<HTMLParagraphElement>("runtime-status-message");
const runtimeStatusRefresh = element<HTMLButtonElement>("runtime-status-refresh");
let runtimeStatusLoading = false;
async function loadRuntimeStatus() {
  if (!page.alive() || !page.connected() || runtimeStatusLoading) return;
  if (!coreCapabilities.includes("get_runtime_status")) {
    runtimeStatusMessage.textContent = "当前邮件核心不支持运行诊断。";
    return;
  }
  runtimeStatusLoading = true;
  runtimeStatusRefresh.disabled = true;
  runtimeStatusMessage.textContent = "正在读取运行诊断…";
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
    runtimeStatusMessage.textContent =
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
      sandbox;
  } catch (error) {
    if (!page.alive()) return;
    runtimeStatusMessage.textContent = `无法读取运行诊断：${errorText(error)}`;
  } finally {
    runtimeStatusLoading = false;
    if (page.alive()) runtimeStatusRefresh.disabled = !page.connected();
  }
}
listen(runtimeStatusSection, "toggle", () => {
  if (runtimeStatusSection.open) void loadRuntimeStatus();
});
listen(runtimeStatusRefresh, "click", () => {
  void loadRuntimeStatus();
});
listen(backupStart, "click", () => {
  void maintenanceFlow.backup();
});

const passwordDialog = element<HTMLDialogElement>("password-dialog");
const replacementPassword = element<HTMLInputElement>("replacement-password");
const passwordMessage = element<HTMLParagraphElement>("password-message");
const passwordFlow = createPasswordFlow(page, {
  save: () => invoke("update_password", { password: replacementPassword.value }),
  restart: relaunch,
  clearPassword() {
    replacementPassword.value = "";
  },
  changed(state) {
    passwordMessage.textContent = state.message;
    element<HTMLButtonElement>("password-submit").disabled = state.busy;
    element<HTMLButtonElement>("password-cancel").disabled = state.busy;
  },
});
function openPassword() {
  if (passwordFlow.open()) passwordDialog.showModal();
}
listen(passwordDialog, "close", () => {
  if (!passwordDialog.open) passwordFlow.close();
});
listen(passwordDialog, "cancel", (event) => {
  if (passwordFlow.busy()) event.preventDefault();
  else passwordFlow.close();
});
listen(element<HTMLButtonElement>("password-cancel"), "click", () => {
  if (!passwordFlow.busy()) {
    passwordFlow.close();
    passwordDialog.close();
  }
});
listen(element<HTMLFormElement>("password-form"), "submit", (event) => {
  event.preventDefault();
  void passwordFlow.submit();
});

const setupPort = createSetupPort();
const portInput = setupForm.elements.namedItem("port") as HTMLInputElement;
const transportInput = setupForm.elements.namedItem("transport") as HTMLSelectElement;
listen(portInput, "input", () => setupPort.edited());
listen(transportInput, "change", () => {
  const suggested = setupPort.select(transportInput.value);
  if (suggested !== undefined) portInput.value = suggested;
});

page.own(() => {
  (setupForm.elements.namedItem("password") as HTMLInputElement).value = "";
});
const fieldText = (fields: FormData, name: string) => {
  const value = fields.get(name);
  return typeof value === "string" ? value : "";
};
const submitAccountSetup = createAccountSetupFlow({
  active: page.alive,
  async save() {
    const fields = new FormData(setupForm);
    const setup = {
      account_id: fieldText(fields, "account_id").trim() || fieldText(fields, "username").trim(),
      host: fieldText(fields, "host"),
      port: Number(fields.get("port")),
      transport: fieldText(fields, "transport"),
      username: fieldText(fields, "username"),
      mailbox: fieldText(fields, "mailbox"),
      password: fieldText(fields, "password"),
    };
    await invoke("configure_account", { setup });
  },
  restart: relaunch,
  clearPassword() {
    (setupForm.elements.namedItem("password") as HTMLInputElement).value = "";
  },
  busy(value) {
    element<HTMLButtonElement>("setup-submit").disabled = value;
  },
  saved() {
    // Disabled fields also stop required-password validation blocking restart-only retries.
    for (const field of setupForm.querySelectorAll<HTMLInputElement | HTMLSelectElement>(
      "input, select",
    )) {
      field.disabled = true;
    }
    element<HTMLButtonElement>("setup-submit").textContent = "重新启动";
  },
  status(text) {
    element<HTMLParagraphElement>("setup-message").textContent = text;
  },
  saveError(error) {
    element<HTMLParagraphElement>("setup-message").textContent =
      `无法保存账号：${errorText(error)}`;
  },
});
listen(setupForm, "submit", (event) => {
  event.preventDefault();
  void submitAccountSetup();
});

const shortcutsDialog = element<HTMLDialogElement>("shortcuts-dialog");
let shortcutReturnFocus: HTMLElement | null = null;
let shortcutReturnMessage: string | null = null;
for (const shortcut of shortcuts) {
  const term = document.createElement("dt");
  const key = document.createElement("kbd");
  key.textContent = shortcut.key;
  term.append(key);
  const description = document.createElement("dd");
  description.textContent = shortcut.description;
  element("shortcuts-list").append(term, description);
}
function showShortcuts() {
  if (!page.alive() || document.querySelector("dialog[open]")) return;
  shortcutReturnFocus =
    document.activeElement instanceof HTMLElement ? document.activeElement : null;
  shortcutReturnMessage = focusedMessage();
  shortcutsDialog.showModal();
}
listen(element("shortcuts-close"), "click", () => shortcutsDialog.close());
listen(shortcutsDialog, "close", () => {
  if (shortcutReturnMessage) focusMessage(shortcutReturnMessage);
  else if (shortcutReturnFocus?.isConnected) shortcutReturnFocus.focus();
});
listen(document, "keydown", (event) => {
  if (!page.alive()) return;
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
    modal: Boolean(document.querySelector("dialog[open]")),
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
  if (!setupPane.hidden || !action) return;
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
