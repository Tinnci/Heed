import contract from "../../shared/sync-errors.json" with { type: "json" };

export function describeSyncError(code: string | null | undefined) {
  if (!code) return contract.unknown;
  const entry = Object.entries(contract.errors).find(([key]) => key === code);
  return entry ? entry[1] : contract.unknown;
}

export type SyncReport = {
  mailbox_id: string;
  inserted: number;
  updated: number;
  deactivated: number;
  uidvalidity_reset: boolean;
};

export type SyncStatus = {
  phase: string;
  last_success_at: number | null;
  last_error_at: number | null;
  error_code: string | null;
  next_attempt_at: number | null;
  last_report?: SyncReport | null;
};

function describeCredentialError(code: string | null | undefined): string | null {
  switch (code) {
    case "credential_missing":
      return "未在系统凭据库中找到该账号密码，请重新配置或更新登录密码后重启。";
    case "credential_locked_or_unavailable":
      return "系统凭据库已锁定或不可用，请解锁凭据库后重新启动。";
    case "credential_access_denied":
      return "系统拒绝访问该账号凭据，请检查权限后重新启动。";
    case "credential_invalid_format":
      return "系统凭据库中的密码记录格式无效，请重新保存登录密码后重启。";
    case "credential_backend_error":
      return "系统凭据库返回错误，请检查系统凭据服务后重新启动。";
    default:
      return code ? `凭据读取失败（${code}），请检查凭据库后重新启动。` : null;
  }
}

export function describeSync(
  status: SyncStatus | null,
  online: boolean,
  formatDate: (time: number) => string,
  credentialError?: string | null,
) {
  const time = (value: number | null | undefined) =>
    value == null ? "暂无记录" : formatDate(value);
  const phase = online ? (status?.phase ?? "starting") : "offline";
  let summary = "等待同步";
  if (!online) summary = "离线 · 仅显示本地邮件";
  else if (phase === "running") summary = "正在同步";
  else if (phase === "error")
    summary = status?.next_attempt_at != null ? "同步失败 · 已安排重试" : "同步失败 · 暂无重试计划";
  else if (phase === "interrupted") summary = "上次同步中断 · 等待恢复";
  else if (phase === "idle")
    summary = status?.last_success_at != null ? "上次同步成功" : "等待首次同步成功";
  else if (phase !== "starting") summary = "同步状态未知";
  const failed = status?.phase === "error" || status?.phase === "interrupted";
  const historicalError = !online && failed;
  const meaning = describeSyncError(status?.error_code);
  const credentialHint = !online ? describeCredentialError(credentialError) : null;
  const report = status?.last_report;
  const lastReport = report
    ? `新增 ${report.inserted}，更新 ${report.updated}，停用 ${report.deactivated}${report.uidvalidity_reset ? " · UIDVALIDITY 已重置" : ""}`
    : "暂无记录";
  return {
    phase,
    summary,
    lastSuccess: time(status?.last_success_at),
    lastError: time(status?.last_error_at),
    lastReport,
    errorLabel: historicalError ? "历史错误代码" : "错误代码",
    error: failed ? (status?.error_code ?? "未提供错误代码") : "无当前错误",
    nextAttempt: !online
      ? "离线，未运行后台同步"
      : phase === "running"
        ? "当前同步结束后安排"
        : status?.next_attempt_at != null
          ? `${time(status.next_attempt_at)}（计划时间）`
          : "暂无计划",
    guidance: credentialHint
      ? `缓存邮件仍可阅读；${credentialHint}`
      : historicalError
        ? "当前未运行后台同步；错误代码仅为历史记录，不代表当前连接状态。缓存邮件仍可阅读，重新启动后可尝试恢复连接。"
        : !online
          ? "缓存邮件仍可阅读；检查登录凭据并重新启动以恢复连接。"
          : failed
            ? `${meaning.label}。${meaning.description}`
            : "计划时间不保证届时连接成功；上次成功也不代表当前网络可用。",
  };
}
