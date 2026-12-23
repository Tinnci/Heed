import { formatCoreError } from "./core-errors.ts";
import type { PageLifecycle } from "./page-lifecycle";
export type PasswordState = Readonly<{ busy: boolean; message: string }>;

export function createPasswordFlow(
  page: PageLifecycle,
  port: {
    save(): Promise<unknown>;
    restart(): Promise<unknown>;
    clearPassword(): void;
    changed(state: PasswordState): void;
  },
) {
  let opened = false,
    revision = 0,
    busy = false,
    message = "";
  const publish = () => {
    if (page.alive() && opened) port.changed({ busy, message });
  };
  page.own(() => {
    opened = false;
    revision++;
    port.clearPassword();
  });
  return {
    busy: () => busy,
    open() {
      if (!page.alive() || opened) return false;
      opened = true;
      revision++;
      message = busy ? "上次保存尚未确认；关闭窗口不会取消请求，请核对结果后继续。" : "";
      port.clearPassword();
      publish();
      return true;
    },
    close() {
      if (!page.alive() || !opened) return;
      opened = false;
      revision++;
      port.clearPassword();
    },
    async submit() {
      if (!page.alive() || !opened || busy) return;
      const current = revision;
      const valid = () => page.alive() && opened && revision === current;
      busy = true;
      message = "正在保存密码…";
      publish();
      try {
        try {
          await port.save();
        } catch (error) {
          if (valid()) message = `无法保存密码：${formatCoreError(error)}`;
          return;
        } finally {
          // Closing/disposal already clears the old input. Never clear a newer
          // window's draft when the previous window's save finally completes.
          if (valid()) port.clearPassword();
        }
        if (!valid()) return;
        message = "密码已保存，正在重新启动。";
        publish();
        try {
          await port.restart();
        } catch {
          if (valid()) message = "密码已保存。请关闭并重新打开 Heed 完成连接。";
        }
      } finally {
        busy = false;
        // Publish the *current* window's state to release the page-owned lock;
        // stale results never replace its message, clear its input or restart.
        publish();
      }
    },
  };
}
