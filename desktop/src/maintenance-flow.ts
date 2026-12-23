import { formatCoreError } from "./core-errors.ts";
import type { PageLifecycle } from "./page-lifecycle";
import {
  createEventRetention,
  type RetentionResult,
  type RetentionState,
} from "./event-retention.ts";
export type MaintenanceState = Readonly<{
  busy: boolean;
  exportMessage: string;
  exportPath: string;
  backupMessage: string;
  backupPath: string;
  retention: RetentionState;
}>;

export function createMaintenanceFlow(
  page: PageLifecycle,
  port: {
    allowed(kind: "backup" | "exportEvents" | "retention"): boolean;
    exportEvents(): Promise<{ path: string; count: number }>;
    backup(current: () => boolean): Promise<{ backup: string }>;
    prune(days: number, dryRun: boolean, current: () => boolean): Promise<RetentionResult>;
    exportFailed(): Promise<unknown>;
    changed(state: MaintenanceState): void;
  },
) {
  let opened = false,
    revision = 0;
  let job: "backup" | "exportEvents" | null = null;
  let exportMessage = "",
    exportPath = "",
    backupMessage = "",
    backupPath = "";
  let retentionState: RetentionState = {
    busy: false,
    preview: null,
    message: "先预览需要清理的显示记录。",
  };
  const state = (): MaintenanceState => ({
    busy: job !== null || retentionState.busy,
    exportMessage,
    exportPath,
    backupMessage,
    backupPath,
    retention: retentionState,
  });
  const publish = () => {
    if (page.alive() && opened) port.changed(state());
  };
  const retention = createEventRetention({
    active: page.alive,
    request(days, dryRun) {
      const current = revision;
      return port.prune(days, dryRun, () => page.connected() && opened && current === revision);
    },
    changed(value) {
      retentionState = value;
      publish();
    },
  });
  page.own(() => {
    opened = false;
    revision++;
  });
  page.onDisconnect(() => {
    revision++;
    retention.invalidate();
    publish();
  });
  const can = (kind: "backup" | "exportEvents" | "retention") =>
    page.connected() && opened && port.allowed(kind) && !state().busy;
  async function run(kind: "backup" | "exportEvents") {
    if (!can(kind)) return;
    const current = revision;
    const valid = () => page.connected() && opened && current === revision;
    job = kind;
    if (kind === "backup") {
      backupMessage = "正在创建数据库备份，请保持 Heed 打开…";
      backupPath = "";
    } else {
      exportMessage = "正在导出本地事件…";
      exportPath = "";
    }
    publish();
    try {
      if (kind === "backup") {
        const result = await port.backup(valid);
        if (!valid()) return;
        backupPath = result.backup;
        backupMessage = "备份完成。可复制文件位置；建议另存到独立存储设备。";
      } else {
        const result = await port.exportEvents();
        if (!valid()) return;
        exportPath = result.path;
        exportMessage = `已导出 ${result.count} 条事件。可复制下方文件位置。`;
      }
    } catch (error) {
      if (!valid()) return;
      if (kind === "exportEvents") {
        await port.exportFailed();
        if (!valid()) return;
      }
      const text = formatCoreError(error);
      if (kind === "backup")
        backupMessage = `未收到备份完成确认：${text}。请检查 backups 目录；重试不会覆盖已有备份。`;
      else exportMessage = `导出未完成：${text}。可以重试。`;
    } finally {
      job = null;
      publish();
    }
  }
  return {
    state,
    open() {
      if (!page.alive() || opened) return false;
      opened = true;
      revision++;
      exportPath = backupPath = "";
      exportMessage = backupMessage = job
        ? "上次请求尚未确认；关闭窗口不会取消操作，请核对结果后继续。"
        : "";
      retention.invalidate();
      publish();
      return true;
    },
    close() {
      if (!page.alive() || !opened) return;
      opened = false;
      revision++;
      retention.invalidate();
    },
    invalidate() {
      if (page.alive() && opened) retention.invalidate();
    },
    backup: () => run("backup"),
    exportEvents: () => run("exportEvents"),
    async prune(days: number, apply = false) {
      if (can("retention")) await retention.run(days, apply);
    },
  };
}
