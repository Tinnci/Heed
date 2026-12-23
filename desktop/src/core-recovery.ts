export function createCoreRecovery(actions: {
  active?(): boolean;
  restart(): Promise<unknown>;
  status(message: string, busy: boolean): void;
}) {
  let busy = false;
  return async () => {
    if (busy || actions.active?.() === false) return;
    busy = true;
    actions.status("正在重新打开 Heed…", true);
    try {
      await actions.restart();
    } catch {
      if (actions.active?.() === false) return;
      actions.status("自动重开失败，请关闭并重新打开 Heed；也可以再次尝试。", false);
      busy = false;
    }
    // A successful restart ends this page; don't allow a second restart meanwhile.
  };
}
