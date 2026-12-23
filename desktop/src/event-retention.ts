import { formatCoreError } from "./core-errors.ts";

export type RetentionResult = {
  kind: string;
  keep_days: number;
  before_ms: number;
  dry_run: boolean;
  eligible: number;
  deleted: number;
};
export type RetentionState = {
  busy: boolean;
  preview: RetentionResult | null;
  message: string;
};

export function createEventRetention(actions: {
  active?(): boolean;
  request(days: number, dryRun: boolean): Promise<RetentionResult>;
  changed(state: RetentionState): void;
}) {
  const active = () => actions.active?.() ?? true;
  let busy = false;
  let revision = 0;
  let preview: RetentionResult | null = null;
  let message = "先预览需要清理的显示记录。";
  function publish() {
    if (active()) actions.changed({ busy, preview, message });
  }
  return {
    invalidate() {
      if (!active()) return;
      revision++;
      preview = null;
      message = busy
        ? "请求仍在进行，关闭窗口不会取消操作；完成后请重新预览核对。"
        : "请重新预览需要清理的显示记录。";
      publish();
    },
    async run(days: number, apply = false) {
      if (!active() || busy) return;
      if (!Number.isInteger(days) || days < 1 || days > 3650) {
        preview = null;
        message = "保留天数须为 1–3650 的整数。";
        publish();
        return;
      }
      if (apply && (!preview || preview.keep_days !== days || preview.eligible === 0)) return;
      const requestRevision = revision;
      preview = null;
      busy = true;
      message = apply ? "正在清理显示记录…" : "正在预览…";
      publish();
      try {
        const result = await actions.request(days, !apply);
        if (!active() || requestRevision !== revision) return;
        if (
          result.kind !== "shown" ||
          result.keep_days !== days ||
          result.dry_run !== !apply ||
          !Number.isSafeInteger(result.eligible) ||
          result.eligible < 0 ||
          !Number.isSafeInteger(result.deleted) ||
          result.deleted < 0 ||
          !Number.isSafeInteger(result.before_ms) ||
          (!apply && result.deleted !== 0)
        )
          throw new Error("invalid retention response");
        if (apply) message = `已删除 ${result.deleted} 条过期显示记录。`;
        else {
          preview = result;
          message = `预览：${result.eligible} 条显示记录早于 ${new Date(result.before_ms).toLocaleString()}。`;
        }
      } catch (error) {
        if (!active() || requestRevision !== revision) return;
        message = apply
          ? "未收到清理确认，结果可能已生效。请重新预览核对，不会自动重试。"
          : `预览失败：${formatCoreError(error)}。请重试。`;
      } finally {
        if (active()) {
          if (requestRevision !== revision)
            message = apply
              ? "清理请求已结束，操作可能已生效；请重新预览核对。"
              : "请重新预览需要清理的显示记录。";
          busy = false;
          publish();
        }
      }
    },
  };
}
