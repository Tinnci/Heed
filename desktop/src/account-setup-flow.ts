// Account creation is one-way after the host acknowledges it. A failed relaunch
// must never send configure_account again for the already configured profile.
export function createAccountSetupFlow(actions: {
  active?(): boolean;
  save(): Promise<unknown>;
  restart(): Promise<unknown>;
  clearPassword(): void;
  busy(value: boolean): void;
  saved(): void;
  status(message: string): void;
  saveError(error: unknown): void;
}) {
  const active = () => actions.active?.() ?? true;
  let saved = false;
  let busy = false;
  return async () => {
    if (!active() || busy) return;
    busy = true;
    actions.busy(true);
    try {
      if (!saved) {
        actions.status("正在保存账号…");
        try {
          await actions.save();
        } catch (error) {
          if (active()) actions.saveError(error);
          return;
        } finally {
          actions.clearPassword();
        }
        if (!active()) return;
        saved = true;
        actions.saved();
      }
      actions.status("账号已保存，正在重新启动。");
      try {
        await actions.restart();
      } catch {
        if (active())
          actions.status("账号已保存，但自动重启失败。请点击重新启动，或关闭并重新打开 Heed。");
      }
    } finally {
      busy = false;
      if (active()) actions.busy(false);
    }
  };
}
