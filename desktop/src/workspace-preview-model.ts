// Development-only, in-memory ports for the real mail controller. No Tauri,
// network, credentials, database, production events or persistent storage.
import { createMailController } from "./mail-controller.ts";
import { createPageLifecycle } from "./page-lifecycle.ts";
import type { MessageDetail } from "./mail-workspace.ts";

const samples = [
  [
    "林知夏 · 产品组",
    "周四的设计评审：把阅读体验放在第一位",
    "知夏，你好：\n\n这次评审想先讨论一个具体场景：早上打开收件箱，用十分钟看清今天需要关注的邮件。\n\n请先试试列表、搜索和正文之间的切换。打开邮件不会自动标为已读；处理完成后，你可以主动标记。\n\n我们关心的不是一屏能塞进多少按钮，而是长主题能否读清、正文是否容易到达，以及返回列表时能否找到刚才的位置。\n\n周四见。\n林知夏",
  ],
  [
    "陈以安",
    "接口联调确认 / API review notes for the next release",
    "你好，\n\n联调记录已整理。请搜索「联调」试试本地结果，再返回时间列表。\n\n较长的英文行也应自然换行：review-notes-for-the-next-release-with-a-long-unbroken-reference-2026-09-30。\n\n谢谢。",
  ],
  [
    "城市图书馆",
    "预约的《设计中的设计》已经到馆",
    "你预约的书已到馆，可以在本周内领取。\n\n服务时间：09:00—18:00。\n这是用于比较阅读布局的合成通知。",
  ],
  ["周予 · 工程", "离线出差前，确认本地缓存", null],
  [
    "Mira Chen · International Research and Reading Experience Working Group",
    "Small details, better reading",
    "Hello,\n\nA quiet reading surface leaves room for the message itself. The interface should make local state easy to understand.\n\nBest,\nMira",
  ],
  [
    "项目讨论组 · 很长的发件人名称用于检查截断",
    "关于下一阶段工作安排、跨时区讨论与文档归档的补充说明",
    "这封长主题邮件用于比较列表截断与阅读区标题的完整呈现。\n\n所有内容都是合成的，不来自真实邮箱。",
  ],
  ["空正文样例", "只有主题的提醒", ""],
  ["读书小组", "周末见：聊聊最近读过的一本书", "周六下午见。\n\n记得带一本你想分享的书。"],
  ["无主题样例", "", "这封邮件没有主题，但正文依然可以阅读。"],
  ["许南", "九月账单已整理", "九月的记录已经整理完毕，请在方便时核对。"],
  ["社区通讯", "本周活动与开放时间", "本周社区空间照常开放。\n\n欢迎随时过来坐坐。"],
  ["系统通知", "本地资料备份提醒", "这是合成提醒。本预览不会创建或访问任何备份文件。"],
] as const;

export function createWorkspacePreview(
  publish: () => void,
  opened: (id: string, keyboard: boolean) => void = () => {},
  settle?: (method: string) => Promise<void>,
) {
  const page = createPageLifecycle();
  const rows: MessageDetail[] = samples.map(([sender, subject, body], index) => ({
    id: `preview-${index + 1}`,
    sender,
    subject,
    body,
    body_cached: body !== null,
    flags: index % 3 === 1 ? ["\\Seen"] : [],
    internal_date: 1790730000 - index * 2400,
  }));
  type Operation = { command_id: string; entry_id: string; desired_seen: boolean; status: string };
  const operations = new Map<string, Operation>();
  const events: { entry_id: string; kind: string }[] = [];
  const calls: string[] = [];
  let sequence = 0,
    banner = "";
  function dispatch(method: string, params: Record<string, unknown>) {
    calls.push(method);
    switch (method) {
      case "hello":
        return {
          protocol_version: 1,
          schema_version: 17,
          capabilities: ["list_messages", "get_message", "get_entry_operation", "search"],
        };
      case "list_messages":
        return { items: rows, next_cursor: null };
      case "get_sync_status":
        return null;
      case "get_message":
        return rows.find((row) => row.id === params.id) ?? null;
      case "search": {
        // The production controller quotes literal FTS input. This preview only
        // simulates a case-insensitive substring search, not SQLite FTS ranking.
        const terms = [...String(params.query).matchAll(/"((?:[^"]|"")*)"/gu)].map((match) =>
          match[1].replaceAll('""', '"').toLocaleLowerCase(),
        );
        return rows.filter((row) =>
          terms.every((term) =>
            [row.sender, row.subject, row.body ?? ""].some((value) =>
              value.toLocaleLowerCase().includes(term),
            ),
          ),
        );
      }
      case "get_entry_operation":
        return [...operations.values()].reverse().find((op) => op.entry_id === params.id) ?? null;
      case "get_operation":
        return operations.get(String(params.command_id)) ?? null;
      case "set_seen": {
        const command = String(params.command_id);
        if (operations.has(command)) return operations.get(command);
        const row = rows.find((row) => row.id === params.entry_id);
        if (!row) throw new Error("合成邮件不存在");
        const operation = {
          command_id: command,
          entry_id: row.id,
          desired_seen: Boolean(params.seen),
          status: "pending",
        };
        operations.set(command, operation);
        return operation;
      }
      case "record_interaction":
        events.push({ entry_id: String(params.entry_id), kind: String(params.kind) });
        return null;
      default:
        throw new Error(`预览不支持此操作：${method}`);
    }
  }
  const mail = createMailController(page, {
    profile: async () => ({ account_id: "synthetic-preview", mailbox: "收件箱", online: false }),
    rpc: async <T>(method: string, params: Record<string, unknown> = {}) => {
      const reply = structuredClone(dispatch(method, params)) as T;
      // Only the test fixture supplies this delayed-reply port. The simulated
      // request has already been accepted; disposal cannot undo its side effects.
      await settle?.(method);
      return reply;
    },
    newCommandId: () => `preview-command-${++sequence}`,
    formatDate: (value) => new Date(value * 1000).toLocaleString("zh-CN"),
    commit: publish,
    service: publish,
    ready() {},
    startupFailed() {},
    opened,
    banner(message) {
      banner = message;
      publish();
    },
    clearBanner() {
      banner = "";
      publish();
    },
    // This offline, finite fixture has no remote changes to poll.
    every: () => () => {},
  });
  return {
    mail,
    dispose: () => page.dispose(),
    banner: () => banner,
    diagnostics: () => ({
      calls: [...calls],
      events: structuredClone(events),
      operations: structuredClone([...operations.values()]),
    }),
  };
}
