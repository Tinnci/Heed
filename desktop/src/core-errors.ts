/** Preserve core recovery instructions across Tauri's serializable rejection. */
export class CoreError extends Error {
  readonly code: string;
  readonly retryable: boolean;
  readonly suggested_action: string;
  constructor(message: string, code: string, retryable: boolean, suggestedAction: string) {
    super(message);
    this.name = "CoreError";
    this.code = code;
    this.retryable = retryable;
    this.suggested_action = suggestedAction;
  }
}
export function coreError(value: unknown): Error {
  if (value instanceof Error) return value;
  if (
    value !== null &&
    typeof value === "object" &&
    "message" in value &&
    "code" in value &&
    "retryable" in value &&
    "suggested_action" in value &&
    typeof value.message === "string" &&
    typeof value.code === "string" &&
    typeof value.retryable === "boolean" &&
    typeof value.suggested_action === "string"
  ) {
    return new CoreError(value.message, value.code, value.retryable, value.suggested_action);
  }
  return new Error(typeof value === "string" ? value : "本地邮件服务返回了无效错误");
}

export function formatCoreError(error: unknown): string {
  if (error instanceof CoreError) {
    const action = error.suggested_action.trim();
    return action
      ? `${error.code}：${error.message}（${action}）`
      : `${error.code}：${error.message}`;
  }
  return error instanceof Error ? error.message : String(error);
}
