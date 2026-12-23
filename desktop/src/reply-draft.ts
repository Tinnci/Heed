export function extractEmailAddress(value: string): string {
  const angled = value.match(/<([^<>]+)>/);
  const candidate = (angled?.[1] ?? value).trim();
  return candidate.includes("@") ? candidate : "";
}

export function replySubject(subject: string): string {
  const trimmed = subject.trim();
  if (!trimmed) return "Re:";
  return /^re:\s*/i.test(trimmed) ? trimmed : `Re: ${trimmed}`;
}

export function parseRecipients(input: string): string[] {
  return input
    .split(/[,;\n]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export type SubmissionGuidance = {
  label: string;
  guidance: string;
  canRetrySend: boolean;
  tone: "neutral" | "warn" | "ok";
};

export function describeSubmissionStatus(status: string): SubmissionGuidance {
  switch (status) {
    case "prepared":
      return {
        label: "已本地冻结（待提交）",
        guidance:
          "Message-ID 与 MIME 已锁定。桌面端尚未接入直接 SMTP 提交；需要发送时请通过核心 CLI 执行显式提交，之后点击「查询回执」。",
        canRetrySend: false,
        tone: "neutral",
      };
    case "pre_data_failed":
      return {
        label: "DATA 前失败（未发出正文）",
        guidance: "服务器在接收正文前拒绝或断开，可新建草稿修正配置或收件人后重试。",
        canRetrySend: true,
        tone: "warn",
      };
    case "outcome_unknown":
      return {
        label: "结果未知（禁止自动重发）",
        guidance:
          "连接在 DATA 阶段中断，邮件可能已受理。请先查证 Sent 副本或与收件人确认，不要盲目重发。",
        canRetrySend: false,
        tone: "warn",
      };
    case "accepted":
      return {
        label: "SMTP 已受理",
        guidance: "服务器已接受该次提交；受理不等于最终送达收件箱。",
        canRetrySend: false,
        tone: "ok",
      };
    case "rejected":
      return {
        label: "SMTP 已拒收",
        guidance: "服务器明确拒绝接收该邮件。请检查回执状态码与收件地址。",
        canRetrySend: true,
        tone: "warn",
      };
    default:
      return {
        label: `未知状态（${status}）`,
        guidance: "请检查核心版本后重新查询回执。",
        canRetrySend: false,
        tone: "warn",
      };
  }
}

export function describeSentCopyStatus(status: string): SubmissionGuidance {
  switch (status) {
    case "not_started":
      return {
        label: "尚未保存副本",
        guidance: "尚未向 Sent 邮箱执行 APPEND。",
        canRetrySend: false,
        tone: "neutral",
      };
    case "outcome_unknown":
      return {
        label: "副本状态未知（仅查证）",
        guidance: "APPEND 结果未确认。恢复时仅按 Message-ID 与 MIME 查证，不会盲目再次 APPEND。",
        canRetrySend: false,
        tone: "warn",
      };
    case "saved":
      return {
        label: "已确认 Sent 副本",
        guidance: "已确认 Sent 邮箱中存在匹配副本。",
        canRetrySend: false,
        tone: "ok",
      };
    case "conflict":
      return {
        label: "副本冲突",
        guidance: "远端存在异常或不一致的 Sent 副本记录，请人工核查。",
        canRetrySend: false,
        tone: "warn",
      };
    default:
      return {
        label: `未知副本状态（${status}）`,
        guidance: "请检查核心版本后重新查询回执。",
        canRetrySend: false,
        tone: "warn",
      };
  }
}

export function forwardSubject(subject: string): string {
  const trimmed = subject.trim();
  if (!trimmed) return "Fwd:";
  return /^(?:fwd|fw):\s*/i.test(trimmed) ? trimmed : `Fwd: ${trimmed}`;
}

/** Deduplicate Reply-All recipients across From/To/Cc while excluding selfAddress. */
export function buildReplyAllRecipients(
  fromHeader: string,
  toHeaders: string[],
  ccHeaders: string[],
  selfAddress: string,
): { to: string[]; cc: string[] } {
  const selfLower = extractEmailAddress(selfAddress).toLowerCase();
  const seen = new Set<string>(selfLower ? [selfLower] : []);
  const collect = (rawList: string[]): string[] => {
    const out: string[] = [];
    for (const raw of rawList) {
      for (const token of parseRecipients(raw)) {
        const addr = extractEmailAddress(token);
        const key = addr.toLowerCase();
        if (!addr || seen.has(key)) continue;
        seen.add(key);
        out.push(addr);
      }
    }
    return out;
  };
  return {
    to: collect([fromHeader, ...toHeaders]),
    cc: collect(ccHeaders),
  };
}

/** Prefix original plain-text body lines with `> ` for reply/forward quoting. */
export function quoteReplyBody(body: string, attribution = ""): string {
  const lines = body
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => (line ? `> ${line}` : ">"));
  const header = attribution.trim() ? `${attribution.trim()}\n` : "";
  return `${header}${lines.join("\n")}`;
}
