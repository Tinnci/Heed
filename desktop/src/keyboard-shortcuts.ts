export const shortcuts = [
  { action: "next", key: "j", description: "下一封邮件（只移动焦点）" },
  { action: "previous", key: "k", description: "上一封邮件（只移动焦点）" },
  { action: "open", key: "Enter", description: "打开焦点邮件；其他按钮沿用原生操作", native: true },
  { action: "unread", key: "u", description: "将当前阅读邮件标为未读；列表中请先打开邮件" },
  { action: "reply", key: "r", description: "展开或收起当前邮件的回复草稿" },
  { action: "sidebar", key: "[", description: "显示或隐藏邮箱侧栏" },
  { action: "search", key: "/", description: "聚焦搜索框" },
  { action: "back", key: "Escape", description: "关闭弹窗或同步详情；清空搜索；从正文返回列表" },
  { action: "help", key: "?", description: "显示快捷键帮助" },
] as const;

type Key = Pick<
  KeyboardEvent,
  | "key"
  | "ctrlKey"
  | "altKey"
  | "metaKey"
  | "shiftKey"
  | "isComposing"
  | "keyCode"
  | "repeat"
  | "defaultPrevented"
>;
type Context = { editable: boolean; search: boolean; modal: boolean; ready: boolean };

export function resolveShortcut(event: Key, context: Context) {
  if (
    event.defaultPrevented ||
    event.isComposing ||
    event.keyCode === 229 ||
    event.ctrlKey ||
    event.altKey ||
    event.metaKey ||
    context.modal
  )
    return null;
  if (event.shiftKey && event.key !== "?") return null;
  if (context.editable && !(context.search && event.key === "Escape")) return null;
  const shortcut = shortcuts.find(({ key }) => key === event.key);
  // Enter stays with native buttons/forms: never synthesize a second click.
  if (!shortcut || "native" in shortcut) return null;
  if (!context.ready && shortcut.action !== "help" && shortcut.action !== "back") return null;
  if (event.repeat && shortcut.action !== "next" && shortcut.action !== "previous") return null;
  return shortcut.action;
}

export function adjacentMessage(ids: string[], current: string | null, direction: -1 | 1) {
  if (!ids.length) return null;
  const index = current === null ? -1 : ids.indexOf(current);
  if (index < 0) return direction === 1 ? ids[0] : ids[ids.length - 1];
  return ids[Math.max(0, Math.min(ids.length - 1, index + direction))];
}

export function restoredMessage(ids: string[], previousId: string, previousIndex: number) {
  if (ids.includes(previousId)) return previousId;
  return ids[Math.max(0, Math.min(previousIndex, ids.length - 1))] ?? null;
}

export function canMarkUnread(state: {
  seen: boolean;
  sameTarget: boolean;
  busy: boolean;
  uncertain: boolean;
}) {
  return state.seen && state.sameTarget && !state.busy && !state.uncertain;
}
