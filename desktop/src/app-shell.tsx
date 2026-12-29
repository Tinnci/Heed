import { useImperativeHandle, useRef, useState, type Ref } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { cn } from "cn";
import { Button, buttonVariants } from "./components/ui/button";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  DisclosureChevron,
} from "./components/ui/collapsible";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "./components/ui/dialog";
import { NativeSelect } from "./components/ui/native-select";
import type { ThemeState } from "./theme";
import type { describeSync } from "./sync-status";
import type { MailboxSummary } from "./mail-controller";
import "./app-shell.css";

export type ShellState = {
  theme: ThemeState;
  sync: ReturnType<typeof describeSync>;
  configured: boolean;
  canSync: boolean;
  syncBusy: boolean;
  connected: boolean;
  readOnly?: boolean;
  coreVersion?: string | null;
  updateStatus?: string;
  recoveryText: string;
  recoveryBusy: boolean;
  mailboxes?: readonly MailboxSummary[];
  selectedMailboxKey?: string;
  sidebarOpen?: boolean;
};
type Actions = {
  theme: (value: string) => void;
  sync: () => void;
  maintenance: () => void;
  password: () => void;
  restart: () => void;
  intelligence?: () => void;
  commandPalette?: () => void;
  selectMailbox?: (key: string) => void;
  toggleSidebar?: () => void;
};
type ShellHandle = { closeSync(): boolean };

function SidebarIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0"
    >
      <rect x="2.25" y="3" width="11.5" height="10" rx="1.75" />
      <path d="M6 3v10" />
    </svg>
  );
}

function SyncIcon({ spinning }: { spinning: boolean }) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={spinning ? "size-3.5 shrink-0 animate-spin" : "size-3.5 shrink-0"}
    >
      <path d="M13.5 8a5.5 5.5 0 1 1-1.35-3.6" />
      <path d="M13.5 3.5v2.8h-2.8" />
    </svg>
  );
}

function SlidersIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0"
    >
      <path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11" />
      <circle cx="5.5" cy="4.5" r="1.25" fill="currentColor" />
      <circle cx="10.5" cy="8" r="1.25" fill="currentColor" />
      <circle cx="6.5" cy="11.5" r="1.25" fill="currentColor" />
    </svg>
  );
}

function SearchSparkIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0"
    >
      <circle cx="7.25" cy="7.25" r="4.5" />
      <path d="m10.8 10.8 2.7 2.7" />
    </svg>
  );
}

const isMacOS =
  typeof navigator !== "undefined" && /mac/i.test(navigator.platform || navigator.userAgent);

function AppShell({
  state,
  actions,
  ref,
}: {
  state: ShellState;
  actions: Actions;
  ref: Ref<ShellHandle>;
}) {
  const toolsButton = useRef<HTMLButtonElement>(null);
  const syncTrigger = useRef<HTMLButtonElement>(null);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [syncOpen, setSyncOpen] = useState(false);
  const syncOpenRef = useRef(false);
  const themeNote = [
    state.theme.storageFailed ? "本次外观已应用，无法保存；重新打开后可能恢复旧设置。" : "",
    state.theme.systemUnavailable && state.theme.preference === "system"
      ? "无法读取系统外观，暂用浅色。"
      : "",
  ]
    .filter(Boolean)
    .join(" ");
  function updateSyncOpen(next: boolean) {
    syncOpenRef.current = next;
    setSyncOpen(next);
  }
  function closeSync() {
    if (!syncOpenRef.current) return false;
    syncOpenRef.current = false;
    flushSync(() => setSyncOpen(false));
    syncTrigger.current?.focus();
    return true;
  }
  function closeTools() {
    setToolsOpen(false);
    toolsButton.current?.focus();
  }
  function toolAction(action: () => void) {
    closeTools();
    action(); // The existing business dialog returns to the visible tools trigger.
  }
  useImperativeHandle(ref, () => ({ closeSync }), []);
  return (
    <>
      <header
        className="topbar"
        data-platform={isMacOS ? "macos" : "default"}
        data-tauri-drag-region=""
      >
        <div className="topbar-left" data-tauri-drag-region="">
          {state.mailboxes && state.mailboxes.length > 0 && actions.toggleSidebar && (
            <Button
              id="sidebar-toggle"
              type="button"
              variant="ghost"
              size="icon-xs"
              className="topbar-icon-btn"
              aria-label={state.sidebarOpen ? "隐藏邮箱侧栏" : "显示邮箱侧栏"}
              aria-pressed={Boolean(state.sidebarOpen)}
              title={state.sidebarOpen ? "隐藏邮箱侧栏" : "显示邮箱侧栏"}
              onClick={actions.toggleSidebar}
            >
              <SidebarIcon />
            </Button>
          )}
          <div className="brand" aria-label="Heed 邮件" data-tauri-drag-region="">
            <span className="brand-mark" aria-hidden="true">
              H
            </span>
            <strong>Heed</strong>
          </div>
          {state.mailboxes && state.mailboxes.length > 0 && actions.selectMailbox && (
            <NativeSelect
              id="mailbox-filter"
              className="topbar-mailbox-select"
              data-sidebar-open={state.sidebarOpen ? "true" : "false"}
              aria-label="邮箱文件夹"
              value={state.selectedMailboxKey ?? ""}
              onChange={(event) => actions.selectMailbox?.(event.currentTarget.value)}
            >
              <option value="">全部邮箱</option>
              {state.mailboxes.map((item) => {
                const value = `${item.account_id}\0${item.mailbox}`;
                return (
                  <option key={value} value={value}>
                    {item.mailbox} ({item.unread_count})
                  </option>
                );
              })}
            </NativeSelect>
          )}
        </div>

        <div className="topbar-drag-spacer" data-tauri-drag-region="" />

        <div className="topbar-right">
          {actions.commandPalette && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="topbar-cmd-trigger"
              aria-label="打开命令面板"
              title={isMacOS ? "命令面板 (⌘K)" : "命令面板 (Ctrl+K)"}
              onClick={actions.commandPalette}
            >
              <SearchSparkIcon />
              <span>命令</span>
              <kbd>{isMacOS ? "⌘K" : "Ctrl+K"}</kbd>
            </Button>
          )}
          {actions.intelligence && state.configured && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="topbar-action"
              title="本地内容与语义搜索"
              onClick={() => {
                updateSyncOpen(false);
                actions.intelligence?.();
              }}
            >
              <SearchSparkIcon />
              <span>全文搜索</span>
            </Button>
          )}
          <Collapsible open={syncOpen} onOpenChange={updateSyncOpen} className="sync-details">
            <CollapsibleTrigger
              ref={syncTrigger}
              type="button"
              data-slot="button"
              data-variant="ghost"
              data-size="sm"
              className={cn(
                buttonVariants({ variant: "ghost", size: "sm" }),
                "shell-sync-trigger justify-between gap-1.5",
              )}
              aria-label={`同步详情：${state.sync.summary}`}
              title={state.sync.summary}
            >
              <span id="sync-state" className="sync-state" data-phase={state.sync.phase}>
                {state.sync.summary}
              </span>
              <DisclosureChevron />
            </CollapsibleTrigger>
            <CollapsibleContent className="sync-panel-wrap">
              <div className="sync-panel" tabIndex={0}>
                <div className="sync-panel-header">
                  <span
                    className="sync-status-dot"
                    data-phase={state.sync.phase}
                    aria-hidden="true"
                  />
                  <p id="sync-summary">{state.sync.summary}</p>
                </div>
                <dl className="sync-panel-props">
                  <dt>上次成功</dt>
                  <dd
                    id="sync-success"
                    data-muted={state.sync.lastSuccess === "暂无记录" ? "true" : undefined}
                  >
                    {state.sync.lastSuccess}
                  </dd>
                  <dt>上次失败</dt>
                  <dd
                    id="sync-error-time"
                    data-muted={state.sync.lastError === "暂无记录" ? "true" : undefined}
                  >
                    {state.sync.lastError}
                  </dd>
                  <dt id="sync-error-label">{state.sync.errorLabel}</dt>
                  <dd
                    id="sync-error"
                    data-muted={state.sync.error === "无当前错误" ? "true" : undefined}
                  >
                    {state.sync.error}
                  </dd>
                  <dt>下次尝试</dt>
                  <dd
                    id="sync-next"
                    data-muted={
                      state.sync.nextAttempt === "暂无计划" ||
                      state.sync.nextAttempt === "离线，未运行后台同步"
                        ? "true"
                        : undefined
                    }
                  >
                    {state.sync.nextAttempt}
                  </dd>
                  <dt>上次扫描</dt>
                  <dd
                    id="sync-last-report"
                    data-muted={state.sync.lastReport === "暂无记录" ? "true" : undefined}
                  >
                    {state.sync.lastReport}
                  </dd>
                </dl>
                <div className="sync-panel-footer">
                  <p id="sync-guidance">{state.sync.guidance}</p>
                </div>
              </div>
            </CollapsibleContent>
          </Collapsible>
          <Button
            id="sync-button"
            variant="ghost"
            size="sm"
            type="button"
            className="topbar-action"
            disabled={
              !state.canSync || !state.connected || Boolean(state.readOnly) || state.syncBusy
            }
            onClick={actions.sync}
          >
            <SyncIcon spinning={state.syncBusy} />
            <span>{state.readOnly ? "只读模式" : state.syncBusy ? "同步中…" : "同步"}</span>
          </Button>
          <Button
            id="tools-button"
            ref={toolsButton}
            variant="ghost"
            size="sm"
            type="button"
            className="topbar-action"
            aria-haspopup="dialog"
            onClick={() => {
              updateSyncOpen(false);
              setToolsOpen(true);
            }}
          >
            <SlidersIcon />
            <span>工具</span>
          </Button>
        </div>
      </header>
      <p id="theme-note" className="theme-note" role="status" hidden={!themeNote}>
        {themeNote}
      </p>
      <aside
        id="core-recovery"
        className="core-recovery"
        hidden={state.connected}
        aria-label="本地邮件服务恢复"
      >
        <p id="core-recovery-message" role="alert">
          {state.recoveryText}
        </p>
        <Button
          id="core-restart"
          variant="outline"
          size="sm"
          type="button"
          disabled={state.recoveryBusy}
          onClick={actions.restart}
        >
          重新打开 Heed
        </Button>
      </aside>
      <Dialog
        open={toolsOpen}
        onOpenChange={(open) => {
          setToolsOpen(open);
          if (
            !open &&
            document.activeElement === document.body &&
            !document.querySelector('dialog[open], [data-slot="dialog-content"][data-open]')
          ) {
            toolsButton.current?.focus();
          }
        }}
      >
        <DialogContent id="tools-dialog" className="w-[min(360px,calc(100vw-32px))]">
          <DialogHeader>
            <DialogTitle id="tools-title">工具与外观</DialogTitle>
            <Button id="tools-close" variant="ghost" size="sm" type="button" onClick={closeTools}>
              关闭
            </Button>
          </DialogHeader>
          <DialogBody className="grid gap-3">
            <div className="tools-section">
              <span className="tools-section-label">外观</span>
              <label className="theme-control" htmlFor="theme-select">
                主题模式
                <NativeSelect
                  id="theme-select"
                  aria-describedby="theme-scope tools-theme-note"
                  value={state.theme.preference}
                  onChange={(event) => actions.theme(event.currentTarget.value)}
                >
                  <option value="system">跟随系统</option>
                  <option value="light">浅色</option>
                  <option value="dark">深色</option>
                </NativeSelect>
              </label>
              <div className="tools-theme-pills" role="group" aria-label="快捷切换外观">
                {(
                  [
                    ["system", "跟随系统"],
                    ["light", "浅色"],
                    ["dark", "深色"],
                  ] as const
                ).map(([value, label]) => (
                  <Button
                    key={value}
                    type="button"
                    variant={state.theme.preference === value ? "secondary" : "ghost"}
                    size="xs"
                    aria-pressed={state.theme.preference === value}
                    onClick={() => actions.theme(value)}
                  >
                    {label}
                  </Button>
                ))}
              </div>
              <p id="theme-scope">仅调整阅读界面；窗口外观仍由系统控制。</p>
              <p id="tools-theme-note" role="status" hidden={!themeNote}>
                {themeNote}
              </p>
            </div>
            <div className="tools-section">
              <span className="tools-section-label">功能与维护</span>
              {actions.intelligence && (
                <Button
                  id="intelligence-button"
                  variant="outline"
                  type="button"
                  className="w-full justify-start"
                  onClick={() => {
                    if (actions.intelligence) toolAction(actions.intelligence);
                  }}
                >
                  本地内容搜索与后台处理
                </Button>
              )}
              <Button
                id="export-button"
                variant="outline"
                type="button"
                className="w-full justify-start"
                onClick={() => toolAction(actions.maintenance)}
              >
                数据维护
              </Button>
              <Button
                id="password-button"
                variant="outline"
                type="button"
                className="w-full justify-start"
                hidden={!state.configured}
                onClick={() => toolAction(actions.password)}
              >
                更新登录密码
              </Button>
            </div>
            {(state.coreVersion || state.updateStatus) && (
              <div className="tools-meta">
                {state.coreVersion && <p id="core-version">Core {state.coreVersion}</p>}
                {state.updateStatus && <p id="update-status">{state.updateStatus}</p>}
              </div>
            )}
          </DialogBody>
        </DialogContent>
      </Dialog>
    </>
  );
}

// One root owns the whole shell. Native dialog/details own their open state, so
// status snapshots never reopen panels or disturb the focused select/button.
export function mountAppShell(container: HTMLElement, actions: Actions, initial: ShellState) {
  const root = createRoot(container);
  const ref: { current: ShellHandle | null } = { current: null };
  let disposed = false;
  function update(state: ShellState) {
    if (!disposed)
      flushSync(() => root.render(<AppShell state={state} actions={actions} ref={ref} />));
  }
  update(initial);
  return {
    update,
    closeSync: () => ref.current?.closeSync() ?? false,
    dispose() {
      disposed = true;
      root.unmount();
    },
  };
}
