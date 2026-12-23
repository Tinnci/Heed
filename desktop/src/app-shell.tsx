import { useImperativeHandle, useRef, type Ref } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button } from "./components/ui/button";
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
};
type Actions = {
  theme: (value: string) => void;
  sync: () => void;
  maintenance: () => void;
  password: () => void;
  restart: () => void;
  intelligence?: () => void;
  selectMailbox?: (key: string) => void;
};
type ShellHandle = { closeSync(): boolean };

function AppShell({
  state,
  actions,
  ref,
}: {
  state: ShellState;
  actions: Actions;
  ref: Ref<ShellHandle>;
}) {
  const tools = useRef<HTMLDialogElement>(null);
  const toolsButton = useRef<HTMLButtonElement>(null);
  const details = useRef<HTMLDetailsElement>(null);
  const themeNote = [
    state.theme.storageFailed ? "本次外观已应用，无法保存；重新打开后可能恢复旧设置。" : "",
    state.theme.systemUnavailable && state.theme.preference === "system"
      ? "无法读取系统外观，暂用浅色。"
      : "",
  ]
    .filter(Boolean)
    .join(" ");
  function closeSync() {
    if (!details.current?.open) return false;
    details.current.open = false;
    details.current.querySelector("summary")?.focus();
    return true;
  }
  function closeTools() {
    tools.current?.close();
    toolsButton.current?.focus();
  }
  function toolAction(action: () => void) {
    closeTools();
    action(); // The existing business dialog returns to the visible tools trigger.
  }
  useImperativeHandle(ref, () => ({ closeSync }), []);
  return (
    <>
      <header className="topbar">
        <div className="brand" aria-label="Heed 邮件">
          <span className="brand-mark" aria-hidden="true">
            H
          </span>
          <strong>Heed</strong>
        </div>
        <details ref={details} className="sync-details">
          <summary
            className="shell-sync-trigger"
            aria-label={`同步详情：${state.sync.summary}`}
            title={state.sync.summary}
          >
            <span id="sync-state" className="sync-state" data-phase={state.sync.phase}>
              {state.sync.summary}
            </span>
          </summary>
          <div className="sync-panel" tabIndex={0}>
            <p id="sync-summary">{state.sync.summary}</p>
            <dl>
              <dt>上次成功</dt>
              <dd id="sync-success">{state.sync.lastSuccess}</dd>
              <dt>上次失败</dt>
              <dd id="sync-error-time">{state.sync.lastError}</dd>
              <dt id="sync-error-label">{state.sync.errorLabel}</dt>
              <dd id="sync-error">{state.sync.error}</dd>
              <dt>下次尝试</dt>
              <dd id="sync-next">{state.sync.nextAttempt}</dd>
              <dt>上次扫描</dt>
              <dd id="sync-last-report">{state.sync.lastReport}</dd>
            </dl>
            <p id="sync-guidance">{state.sync.guidance}</p>
          </div>
        </details>
        {state.mailboxes && state.mailboxes.length > 0 && actions.selectMailbox && (
          <NativeSelect
            id="mailbox-filter"
            aria-label="邮箱文件夹"
            value={state.selectedMailboxKey ?? ""}
            onChange={(event) => actions.selectMailbox?.(event.currentTarget.value)}
          >
            <option value="">All mailboxes</option>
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
        <Button
          id="sync-button"
          variant="outline"
          size="sm"
          type="button"
          disabled={!state.canSync || !state.connected || Boolean(state.readOnly) || state.syncBusy}
          onClick={actions.sync}
        >
          {state.readOnly ? "只读模式" : state.syncBusy ? "正在请求…" : "立即同步"}
        </Button>
        <Button
          id="tools-button"
          ref={toolsButton}
          variant="outline"
          size="sm"
          type="button"
          aria-haspopup="dialog"
          onClick={() => {
            if (details.current) details.current.open = false;
            tools.current?.showModal();
          }}
        >
          工具与外观
        </Button>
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
      <dialog
        ref={tools}
        id="tools-dialog"
        className="shell-tools"
        aria-labelledby="tools-title"
        onClose={() => {
          // Native close is queued. An explicit hand-off or later user focus already
          // owns its destination; only repair genuinely lost focus on the body.
          if (document.activeElement === document.body && !document.querySelector("dialog[open]"))
            toolsButton.current?.focus();
        }}
      >
        <div className="shell-tools-heading">
          <h2 id="tools-title">工具与外观</h2>
          <Button
            id="tools-close"
            variant="ghost"
            size="sm"
            type="button"
            autoFocus
            onClick={closeTools}
          >
            关闭
          </Button>
        </div>
        <label className="theme-control" htmlFor="theme-select">
          外观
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
        <p id="theme-scope">仅调整阅读界面；窗口外观仍由系统控制。</p>
        <p id="tools-theme-note" role="status" hidden={!themeNote}>
          {themeNote}
        </p>
        {actions.intelligence && (
          <Button
            id="intelligence-button"
            variant="outline"
            type="button"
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
          onClick={() => toolAction(actions.maintenance)}
        >
          数据维护
        </Button>
        <Button
          id="password-button"
          variant="outline"
          type="button"
          hidden={!state.configured}
          onClick={() => toolAction(actions.password)}
        >
          更新登录密码
        </Button>
        {state.coreVersion && <p id="core-version">Core {state.coreVersion}</p>}
        {state.updateStatus && <p id="update-status">{state.updateStatus}</p>}
      </dialog>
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
