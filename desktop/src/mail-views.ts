export type GroupBy = "none" | "project_tag" | "sender" | "date";

export type MailView = {
  id: string;
  name: string;
  color: string;
  query: string;
  unreadOnly?: boolean;
  groupBy?: GroupBy;
};

export type GroupableMessage = {
  id: string;
  sender: string;
  subject: string;
  internal_date: number;
};

export type MessageGroup<T extends GroupableMessage> = {
  key: string;
  label: string;
  items: T[];
};

const STORAGE_KEY = "heed.mail.views.v1";

export const DEFAULT_VIEWS: readonly MailView[] = [
  {
    id: "unread",
    name: "未读",
    color: "#2563eb",
    query: "",
    unreadOnly: true,
    groupBy: "none",
  },
  {
    id: "daily-reports",
    name: "日报",
    color: "#059669",
    query: "日报",
    groupBy: "project_tag",
  },
  {
    id: "releases",
    name: "版本发布",
    color: "#7c3aed",
    query: "释放",
    groupBy: "project_tag",
  },
];

export function isGroupBy(value: string): value is GroupBy {
  return value === "none" || value === "project_tag" || value === "sender" || value === "date";
}

export function extractProjectTag(subject: string): string {
  const trimmed = subject.trim();
  const bracket = trimmed.match(/[【[]([A-Za-z0-9][A-Za-z0-9_-]{2,20})[】\]]/);
  if (bracket?.[1]) return bracket[1].toUpperCase();
  const model = trimmed.match(/\b([A-Z]{1,4}\d{3,6}[A-Z0-9]{0,6})\b/);
  if (model?.[1]) return model[1];
  return "其他";
}

function normalizeSender(sender: string): string {
  const trimmed = sender.trim();
  if (!trimmed) return "未知发件人";
  const angle = trimmed.indexOf("<");
  if (angle > 0) {
    const display = trimmed
      .slice(0, angle)
      .trim()
      .replace(/^["']|["']$/g, "");
    if (display) return display;
  }
  const at = trimmed.indexOf("@");
  if (at > 0) return trimmed.slice(0, at);
  return trimmed;
}

function dateBucketLabel(timestampSec: number, nowSec: number): { key: string; label: string } {
  if (!Number.isFinite(timestampSec) || timestampSec <= 0) {
    return { key: "4-unknown", label: "时间未知" };
  }
  const now = new Date(nowSec * 1000);
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
  if (timestampSec >= startOfToday) return { key: "1-today", label: "今天" };
  if (timestampSec >= startOfToday - 86400) return { key: "2-yesterday", label: "昨天" };
  if (timestampSec >= startOfToday - 6 * 86400) return { key: "3-week", label: "近 7 天" };
  return { key: "4-older", label: "更早" };
}

export function groupMessages<T extends GroupableMessage>(
  messages: readonly T[],
  groupBy: GroupBy,
  nowSec: number = Math.floor(Date.now() / 1000),
): MessageGroup<T>[] {
  if (groupBy === "none") {
    return [{ key: "all", label: "", items: [...messages] }];
  }
  const map = new Map<string, MessageGroup<T>>();
  for (const msg of messages) {
    let key: string;
    let label: string;
    if (groupBy === "project_tag") {
      label = extractProjectTag(msg.subject || "");
      key = label;
    } else if (groupBy === "sender") {
      label = normalizeSender(msg.sender || "");
      key = label.toLowerCase();
    } else {
      const bucket = dateBucketLabel(msg.internal_date, nowSec);
      key = bucket.key;
      label = bucket.label;
    }
    const existing = map.get(key);
    if (existing) {
      existing.items.push(msg);
    } else {
      map.set(key, { key, label, items: [msg] });
    }
  }
  const groups = [...map.values()];
  if (groupBy === "date") {
    groups.sort((a, b) => a.key.localeCompare(b.key));
  }
  return groups;
}

export function loadSavedViews(): MailView[] {
  try {
    const raw = globalThis.localStorage?.getItem(STORAGE_KEY);
    if (!raw) return [...DEFAULT_VIEWS];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [...DEFAULT_VIEWS];
    const valid = parsed.filter(
      (item): item is MailView =>
        item &&
        typeof item === "object" &&
        typeof item.id === "string" &&
        typeof item.name === "string" &&
        typeof item.color === "string" &&
        typeof item.query === "string",
    );
    return valid.length > 0 ? valid : [...DEFAULT_VIEWS];
  } catch {
    return [...DEFAULT_VIEWS];
  }
}

export function saveViews(views: readonly MailView[]): void {
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(views));
  } catch {
    // Ignore storage quota or sandbox restrictions.
  }
}
