import { useState } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { Button } from "./components/ui/button";
import { Disclosure } from "./components/ui/collapsible";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "./components/ui/dialog";
import { Input } from "./components/ui/input";
import { NativeSelect } from "./components/ui/native-select";
import { Separator } from "./components/ui/separator";
import { shortcuts } from "./keyboard-shortcuts";
import type { maintenanceCapabilities } from "./maintenance-capabilities";
import type { MaintenanceState } from "./maintenance-flow";
import { createSetupPort } from "./setup-port";

export type SetupFormValues = {
  account_id: string;
  host: string;
  port: number;
  transport: string;
  username: string;
  mailbox: string;
  password: string;
};

export type DialogsState = {
  setupVisible: boolean;
  setupBusy: boolean;
  setupSaved: boolean;
  setupMessage: string;
  shortcutsOpen: boolean;
  maintenanceOpen: boolean;
  maintenanceConnected: boolean;
  maintenanceCapabilities: ReturnType<typeof maintenanceCapabilities>;
  maintenanceMessage: string;
  maintenance: MaintenanceState;
  runtimeStatusMessage: string;
  runtimeStatusLoading: boolean;
  passwordOpen: boolean;
  passwordBusy: boolean;
  passwordMessage: string;
};

export type DialogsActions = {
  onSetupSubmit: (values: SetupFormValues) => void;
  onShortcutsClose: () => void;
  onMaintenanceClose: () => void;
  onBackupStart: () => void;
  onExportStart: () => void;
  onRetentionInput: () => void;
  onRetentionPreview: (days: number) => void;
  onRetentionApply: (days: number) => void;
  onRuntimeStatusOpen: () => void;
  onRuntimeStatusRefresh: () => void;
  onPasswordClose: () => void;
  onPasswordSubmit: (password: string) => void;
};

function SetupView({
  visible,
  busy,
  saved,
  message,
  onSubmit,
}: {
  visible: boolean;
  busy: boolean;
  saved: boolean;
  message: string;
  onSubmit: (values: SetupFormValues) => void;
}) {
  const [setupPort] = useState(() => createSetupPort());
  const [accountId, setAccountId] = useState("");
  const [host, setHost] = useState("");
  const [port, setPort] = useState("993");
  const [transport, setTransport] = useState("implicit_tls");
  const [username, setUsername] = useState("");
  const [mailbox, setMailbox] = useState("INBOX");
  const [password, setPassword] = useState("");

  if (!visible) return null;

  return (
    <section id="setup-pane" className="setup-pane heed-components">
      <div className="setup-card">
        <p className="eyebrow">开始使用</p>
        <h1>连接你的邮箱</h1>
        <p>填写 IMAP 读取设置。密码将保存在系统凭据管理器中。</p>
        <form
          id="setup-form"
          className="setup-form"
          onSubmit={(event) => {
            event.preventDefault();
            onSubmit({
              account_id: accountId.trim() || username.trim(),
              host,
              port: Number(port),
              transport,
              username,
              mailbox,
              password,
            });
            setPassword("");
          }}
        >
          <label htmlFor="setup-account-id">
            本地账号名称（可选）
            <Input
              id="setup-account-id"
              name="account_id"
              type="text"
              value={accountId}
              disabled={saved}
              placeholder="留空使用登录用户名"
              maxLength={256}
              aria-describedby="account-name-help"
              onChange={(event) => setAccountId(event.currentTarget.value)}
            />
          </label>
          <p id="account-name-help" className="field-help">
            仅用于本机区分账号，不参与登录；留空使用登录用户名。
          </p>
          <label htmlFor="setup-host">
            IMAP 服务器
            <Input
              id="setup-host"
              name="host"
              type="text"
              value={host}
              disabled={saved}
              placeholder="imap.example.com"
              required
              maxLength={256}
              onChange={(event) => setHost(event.currentTarget.value)}
            />
          </label>
          <div className="setup-pair">
            <label htmlFor="setup-port">
              端口
              <Input
                id="setup-port"
                name="port"
                type="number"
                value={port}
                disabled={saved}
                min={1}
                max={65535}
                required
                aria-describedby="port-help"
                onChange={(event) => {
                  setupPort.edited();
                  setPort(event.currentTarget.value);
                }}
              />
            </label>
            <label htmlFor="setup-transport">
              连接方式
              <NativeSelect
                id="setup-transport"
                name="transport"
                value={transport}
                disabled={saved}
                aria-describedby="port-help"
                onChange={(event) => {
                  const next = event.currentTarget.value;
                  setTransport(next);
                  const suggested = setupPort.select(next);
                  if (suggested !== undefined) setPort(suggested);
                }}
              >
                <option value="implicit_tls">TLS（993）</option>
                <option value="start_tls">STARTTLS（143）</option>
                <option value="local_plaintext">本机测试</option>
              </NativeSelect>
            </label>
          </div>
          <p id="port-help" className="field-help">
            默认端口随连接方式更新（本机测试为 143）。手动修改后会保留，请以服务商设置为准。
          </p>
          <label htmlFor="setup-username">
            登录用户名
            <Input
              id="setup-username"
              name="username"
              type="text"
              value={username}
              disabled={saved}
              required
              maxLength={256}
              onChange={(event) => setUsername(event.currentTarget.value)}
            />
          </label>
          <label htmlFor="setup-mailbox">
            邮箱名称
            <Input
              id="setup-mailbox"
              name="mailbox"
              type="text"
              value={mailbox}
              disabled={saved}
              required
              maxLength={256}
              onChange={(event) => setMailbox(event.currentTarget.value)}
            />
          </label>
          <label htmlFor="setup-password">
            密码或应用专用密码
            <Input
              id="setup-password"
              name="password"
              type="password"
              value={password}
              disabled={saved}
              required={!saved}
              autoComplete="new-password"
              onChange={(event) => setPassword(event.currentTarget.value)}
            />
          </label>
          <Button id="setup-submit" type="submit" disabled={busy}>
            {saved ? "重新启动" : "保存并连接"}
          </Button>
          <p id="setup-message" role="status">
            {message}
          </p>
        </form>
      </div>
    </section>
  );
}

function DialogsApp({ state, actions }: { state: DialogsState; actions: DialogsActions }) {
  const [retentionDays, setRetentionDays] = useState("90");
  const [replacementPassword, setReplacementPassword] = useState("");
  const busy = !state.maintenanceConnected || state.maintenance.busy;
  const retentionApplyDisabled =
    busy ||
    !state.maintenanceCapabilities.retention ||
    !state.maintenance.retention.preview ||
    state.maintenance.retention.preview.eligible === 0;

  return (
    <>
      <SetupView
        visible={state.setupVisible}
        busy={state.setupBusy}
        saved={state.setupSaved}
        message={state.setupMessage}
        onSubmit={actions.onSetupSubmit}
      />

      <Dialog
        open={state.shortcutsOpen}
        onOpenChange={(open) => {
          if (!open) actions.onShortcutsClose();
        }}
      >
        <DialogContent id="shortcuts-dialog" aria-describedby="shortcuts-note">
          <DialogHeader>
            <DialogTitle id="shortcuts-title">键盘快捷键</DialogTitle>
            <Button
              id="shortcuts-close"
              variant="ghost"
              size="sm"
              type="button"
              onClick={actions.onShortcutsClose}
            >
              关闭
            </Button>
          </DialogHeader>
          <DialogBody className="grid gap-4">
            <DialogDescription id="shortcuts-note">
              输入文字或打开其他弹窗时，字母快捷键暂停。列表到底后可用“加载更多”继续；Tab
              可访问其他按钮，正文获焦后可用方向键滚动。
            </DialogDescription>
            <dl id="shortcuts-list" className="shortcuts-list">
              {shortcuts.map((shortcut) => (
                <div key={shortcut.action} className="contents">
                  <dt>
                    <kbd>{shortcut.key}</kbd>
                  </dt>
                  <dd>{shortcut.description}</dd>
                </div>
              ))}
            </dl>
          </DialogBody>
        </DialogContent>
      </Dialog>

      <Dialog
        open={state.maintenanceOpen}
        onOpenChange={(open) => {
          if (!open) actions.onMaintenanceClose();
        }}
      >
        <DialogContent id="export-dialog">
          <DialogHeader>
            <DialogTitle id="export-title">数据维护</DialogTitle>
            <Button
              id="export-close"
              variant="ghost"
              size="sm"
              type="button"
              onClick={actions.onMaintenanceClose}
            >
              关闭
            </Button>
          </DialogHeader>
          <DialogBody className="grid gap-4">
            {state.maintenanceMessage && (
              <p
                id="maintenance-status"
                role="status"
                className="m-0 text-xs text-muted-foreground"
              >
                {state.maintenanceMessage}
              </p>
            )}
            <Disclosure
              label="数据库备份"
              variant="ghost"
              size="sm"
              className="grid gap-2"
              triggerId="backup-section"
              triggerClassName="w-full"
            >
              <div className="setup-form">
                <p>
                  保存本地邮件、事件和待处理操作；不包含账号配置和登录凭据。备份期间同步与邮件操作可能等待。
                </p>
                <Button
                  id="backup-start"
                  type="button"
                  disabled={busy || !state.maintenanceCapabilities.backup}
                  onClick={actions.onBackupStart}
                >
                  创建数据库备份
                </Button>
                <p id="backup-message" role="status">
                  {state.maintenance.backupMessage}
                </p>
                {state.maintenance.backupPath && (
                  <label id="backup-path-label" htmlFor="backup-path">
                    备份文件位置
                    <Input
                      id="backup-path"
                      type="text"
                      readOnly
                      value={state.maintenance.backupPath}
                      onClick={(event) => event.currentTarget.select()}
                    />
                  </label>
                )}
              </div>
            </Disclosure>

            <Separator />

            <Disclosure
              label="导出事件"
              variant="ghost"
              size="sm"
              className="grid gap-2"
              triggerId="event-export-section"
              triggerClassName="w-full"
            >
              <div className="setup-form">
                <p>将本地交互记录保存为 JSON Lines 文件，包含事件时间、类型和本地邮件标识。</p>
                <Button
                  id="export-start"
                  type="button"
                  disabled={busy || !state.maintenanceCapabilities.exportEvents}
                  onClick={actions.onExportStart}
                >
                  保存到本地
                </Button>
                <p id="export-message" role="status">
                  {state.maintenance.exportMessage}
                </p>
                {state.maintenance.exportPath && (
                  <label id="export-path-label" htmlFor="export-path">
                    文件位置
                    <Input
                      id="export-path"
                      type="text"
                      readOnly
                      value={state.maintenance.exportPath}
                      onClick={(event) => event.currentTarget.select()}
                    />
                  </label>
                )}
              </div>
            </Disclosure>

            <Separator />

            <Disclosure
              label="清理过期显示记录"
              variant="ghost"
              size="sm"
              className="grid gap-2"
              triggerId="retention-section"
              triggerClassName="w-full"
            >
              <div className="setup-form">
                <p>
                  仅清理列表显示记录（shown），保留打开记录、反馈与邮件。删除不可撤销，建议先导出；导出文件不会被清理。
                </p>
                <label htmlFor="retention-days">
                  保留天数
                  <Input
                    id="retention-days"
                    type="number"
                    min={1}
                    max={3650}
                    step={1}
                    value={retentionDays}
                    disabled={busy || !state.maintenanceCapabilities.retention}
                    onChange={(event) => {
                      setRetentionDays(event.currentTarget.value);
                      actions.onRetentionInput();
                    }}
                  />
                </label>
                <p id="retention-message" role="status">
                  {state.maintenance.retention.message}
                </p>
                <p>执行时会重新计算截止时间，实际删除数可能与预览不同。此操作不会启用自动清理。</p>
                <div className="sync-row">
                  <Button
                    id="retention-preview"
                    type="button"
                    variant="outline"
                    disabled={busy || !state.maintenanceCapabilities.retention}
                    onClick={() => actions.onRetentionPreview(Number(retentionDays))}
                  >
                    预览
                  </Button>
                  <Button
                    id="retention-apply"
                    type="button"
                    variant="destructive"
                    disabled={retentionApplyDisabled}
                    onClick={() => actions.onRetentionApply(Number(retentionDays))}
                  >
                    删除过期显示记录
                  </Button>
                </div>
              </div>
            </Disclosure>

            <Separator />

            <Disclosure
              label="运行诊断（只读）"
              variant="ghost"
              size="sm"
              className="grid gap-2"
              triggerId="runtime-status-section"
              triggerClassName="w-full"
              onOpenChange={(open) => {
                if (open) actions.onRuntimeStatusOpen();
              }}
            >
              <div className="setup-form">
                <p id="runtime-status-message" role="status">
                  {state.runtimeStatusMessage}
                </p>
                <Button
                  id="runtime-status-refresh"
                  type="button"
                  variant="outline"
                  disabled={!state.maintenanceConnected || state.runtimeStatusLoading}
                  onClick={actions.onRuntimeStatusRefresh}
                >
                  刷新诊断
                </Button>
              </div>
            </Disclosure>
          </DialogBody>
        </DialogContent>
      </Dialog>

      <Dialog
        open={state.passwordOpen}
        onOpenChange={(open) => {
          if (!open && !state.passwordBusy) {
            setReplacementPassword("");
            actions.onPasswordClose();
          }
        }}
      >
        <DialogContent id="password-dialog">
          <DialogHeader>
            <DialogTitle id="password-title">更新登录密码</DialogTitle>
          </DialogHeader>
          <DialogBody>
            <form
              id="password-form"
              className="setup-form"
              onSubmit={(event) => {
                event.preventDefault();
                const value = replacementPassword;
                setReplacementPassword("");
                actions.onPasswordSubmit(value);
              }}
            >
              <DialogDescription>
                为当前账号保存密码或应用专用密码，然后重新启动连接。密码仅存入系统凭据库。
              </DialogDescription>
              <label htmlFor="replacement-password">
                新密码
                <Input
                  id="replacement-password"
                  type="password"
                  value={replacementPassword}
                  disabled={state.passwordBusy}
                  required
                  autoComplete="new-password"
                  onChange={(event) => setReplacementPassword(event.currentTarget.value)}
                />
              </label>
              <p id="password-message" role="status">
                {state.passwordMessage}
              </p>
              <DialogFooter>
                <Button
                  id="password-cancel"
                  type="button"
                  variant="outline"
                  disabled={state.passwordBusy}
                  onClick={() => {
                    if (!state.passwordBusy) {
                      setReplacementPassword("");
                      actions.onPasswordClose();
                    }
                  }}
                >
                  取消
                </Button>
                <Button id="password-submit" type="submit" disabled={state.passwordBusy}>
                  保存并重新连接
                </Button>
              </DialogFooter>
            </form>
          </DialogBody>
        </DialogContent>
      </Dialog>
    </>
  );
}

export function mountDialogsRoot(
  container: HTMLElement,
  initial: DialogsState,
  actions: DialogsActions,
) {
  const root = createRoot(container);
  let state = initial;
  let disposed = false;
  function render() {
    if (!disposed) {
      flushSync(() => root.render(<DialogsApp state={state} actions={actions} />));
    }
  }
  render();
  return {
    patch(update: Partial<DialogsState>) {
      state = { ...state, ...update };
      render();
    },
    snapshot: () => state,
    dispose() {
      disposed = true;
      root.unmount();
    },
  };
}
