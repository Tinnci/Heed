export type UpdatePhase =
  | "disabled"
  | "idle"
  | "checking"
  | "downloading"
  | "staged"
  | "up_to_date"
  | "error";

export type UpdateStatus = Readonly<{
  enabled: boolean;
  phase: UpdatePhase;
  current_version: string;
  channel: "stable" | "rc" | "dev";
  available_version: string | null;
  error_code: string | null;
  last_checked_at: number | null;
  signing_configured: boolean;
  silent_apply_on_exit: boolean;
}>;

export function describeUpdateStatus(status: UpdateStatus): string {
  if (status.phase === "error") {
    return `自动更新异常（${status.error_code ?? "unknown"}），当前仍停留在 ${status.current_version}。`;
  }
  if (!status.enabled || status.phase === "disabled") {
    if (!status.signing_configured) {
      return `自动更新未启用（未配置签名公钥），当前版本 ${status.current_version}。`;
    }
    return `自动更新已禁用，当前版本 ${status.current_version}。`;
  }
  switch (status.phase) {
    case "checking":
      return "正在静默检查更新…";
    case "downloading":
      return `正在后台下载 ${status.available_version ?? "新版本"}…`;
    case "staged":
      return `已就绪：${status.available_version ?? "新版本"} 将在下次安全退出后静默安装。`;
    case "up_to_date":
      return `已是最新（${status.current_version} · ${status.channel}）。`;
    default:
      return `自动更新就绪（${status.current_version} · ${status.channel}）。`;
  }
}
