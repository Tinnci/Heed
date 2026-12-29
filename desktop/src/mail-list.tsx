import { useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button } from "./components/ui/button";
import { Input } from "./components/ui/input";
import { Badge } from "./components/ui/badge";
import "./mail-list.css";

import type { MailListState as Snapshot } from "./mail-workspace";
import { groupMessages, isGroupBy, type GroupBy } from "./mail-views";
export type { MessageSummary } from "./mail-workspace";

type Actions = {
  search: (query: string) => void;
  more: () => void;
  open: (id: string, keyboard: boolean) => void;
  shortcuts: () => void;
};
type SearchHandle = { clear(): void };

function revealControlFocus({ currentTarget }: { currentTarget: HTMLElement }) {
  // Native focus scrolling only accounts for the border box in WebKit.
  // Respect the local scroll margin so the external ring also stays visible.
  currentTarget.scrollIntoView({ block: "nearest", inline: "nearest" });
}

type ListFilter = "all" | "unread" | "cached";

function MailList({
  state,
  actions,
  ref,
}: {
  state: Snapshot;
  actions: Actions;
  ref: Ref<SearchHandle>;
}) {
  const [draft, setDraft] = useState("");
  const [filter, setFilter] = useState<ListFilter>("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("none");
  const composing = useRef(false);
  const compositionEndTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(compositionEndTimer.current), []);
  useImperativeHandle(ref, () => ({ clear: () => setDraft("") }), []);
  const unreadCount = state.messages.filter(
    (m) => !m.flags.some((flag) => flag.toLowerCase() === "\\seen"),
  ).length;
  const visibleMessages = state.messages.filter((message) => {
    if (filter === "unread") {
      return !message.flags.some((flag) => flag.toLowerCase() === "\\seen");
    }
    if (filter === "cached") {
      return message.body_cached;
    }
    return true;
  });
  const grouped = groupMessages(visibleMessages, groupBy);
  return (
    <>
      <div className="mail-list-header">
        <div className="mail-list-context">
          <p id="mailbox-label" title={state.mailbox}>
            {state.mailbox}
          </p>
          <Button
            id="shortcuts-button"
            type="button"
            variant="ghost"
            size="sm"
            aria-haspopup="dialog"
            aria-keyshortcuts="Shift+/"
            onClick={actions.shortcuts}
          >
            快捷键 ?
          </Button>
        </div>
        <div className="mail-list-title">
          <h1>{state.query ? "搜索结果" : "全部邮件"}</h1>
          <Badge id="message-count" variant="secondary">
            {state.query === null
              ? "尚未加载"
              : filter === "all"
                ? `${state.messages.length}${state.hasMore ? "+" : ""} 封`
                : `${visibleMessages.length} / ${state.messages.length} 封`}
          </Badge>
        </div>
        <p className="mail-list-description" title={state.query || undefined}>
          {state.query ? `“${state.query}” · 最多 100 封` : "按时间排序 · 最新在前"}
        </p>
      </div>
      <form
        id="search-form"
        className="mail-search"
        onSubmit={(event) => {
          event.preventDefault();
          if (composing.current) return;
          // Read the submitted form value, including the browser's native clear action.
          const rawQuery = new FormData(event.currentTarget).get("query");
          const value = typeof rawQuery === "string" ? rawQuery : "";
          setDraft(value);
          if (state.available) actions.search(value.trim());
        }}
      >
        <label htmlFor="search-input" className="sr-only">
          搜索邮件
        </label>
        <Input
          id="search-input"
          name="query"
          type="search"
          placeholder="搜索邮件"
          autoComplete="off"
          aria-describedby="search-scope"
          disabled={!state.available}
          value={draft}
          onFocus={revealControlFocus}
          onCompositionStart={() => {
            clearTimeout(compositionEndTimer.current);
            composing.current = true;
          }}
          onCompositionEnd={() => {
            // Some WebViews dispatch the confirming Enter/submit after compositionend.
            // Guard the remainder of that task, then allow the next deliberate Enter.
            compositionEndTimer.current = setTimeout(() => {
              composing.current = false;
            }, 0);
          }}
          onKeyDown={(event) => {
            if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
              event.stopPropagation();
              if (event.key === "Enter") event.preventDefault();
            }
          }}
          onChange={(event) => {
            const value = event.currentTarget.value;
            setDraft(value);
            if (!value && !composing.current && state.available) actions.search("");
          }}
        />
        <Button type="submit" disabled={!state.available}>
          搜索
        </Button>
      </form>
      <p id="search-scope" className="mail-search-scope">
        本地发件人、主题与已缓存正文
      </p>
      <div className="mail-filter-bar" role="group" aria-label="邮件筛选">
        <Button
          type="button"
          variant={filter === "all" ? "secondary" : "ghost"}
          size="xs"
          aria-pressed={filter === "all"}
          onClick={() => setFilter("all")}
        >
          全部
        </Button>
        <Button
          type="button"
          variant={filter === "unread" ? "secondary" : "ghost"}
          size="xs"
          aria-pressed={filter === "unread"}
          onClick={() => setFilter("unread")}
        >
          未读{unreadCount > 0 ? ` (${unreadCount})` : ""}
        </Button>
        <Button
          type="button"
          variant={filter === "cached" ? "secondary" : "ghost"}
          size="xs"
          aria-pressed={filter === "cached"}
          onClick={() => setFilter("cached")}
        >
          已缓存
        </Button>
        <label className="mail-group-select" title="列表分组方式">
          <span className="sr-only">分组方式</span>
          <select
            aria-label="分组方式"
            value={groupBy}
            onChange={(event) => {
              const next = event.currentTarget.value;
              if (isGroupBy(next)) setGroupBy(next);
            }}
          >
            <option value="none">不分组</option>
            <option value="project_tag">按项目</option>
            <option value="sender">按发件人</option>
            <option value="date">按日期</option>
          </select>
        </label>
      </div>
      <div
        id="list-message"
        className="mail-list-status"
        role="status"
        tabIndex={state.status ? 0 : undefined}
      >
        {state.status}
      </div>
      <div
        id="message-list"
        className="message-list"
        tabIndex={-1}
        role="group"
        aria-label="邮件列表"
        aria-busy={state.loading}
      >
        {state.loading && state.messages.length === 0 && (
          <div className="mail-list-skeleton" aria-hidden="true">
            {[0, 1, 2, 3, 4].map((index) => (
              <div key={index} className="mail-skeleton-row">
                <span className="mail-skeleton-line mail-skeleton-sender animate-pulse" />
                <span className="mail-skeleton-line mail-skeleton-date animate-pulse" />
                <span className="mail-skeleton-line mail-skeleton-subject animate-pulse" />
              </div>
            ))}
          </div>
        )}
        {visibleMessages.length === 0 && state.messages.length > 0 && (
          <div className="mail-filter-empty" role="status">
            <p>{filter === "unread" ? "当前列表没有未读邮件。" : "当前列表没有已缓存邮件。"}</p>
            <Button type="button" variant="ghost" size="xs" onClick={() => setFilter("all")}>
              显示全部
            </Button>
          </div>
        )}
        {grouped.map((group) => (
          <div key={group.key} className="mail-group-section">
            {groupBy !== "none" && (
              <div className="mail-group-header">
                <span className="mail-group-pill">{group.label}</span>
                <span className="mail-group-count">{group.items.length}</span>
              </div>
            )}
            {group.items.map((message) => {
              const unread = !message.flags.some((flag) => flag.toLowerCase() === "\\seen");
              const sender = message.sender || "未知发件人";
              const subject = message.subject || "无主题";
              const date = new Date(message.internal_date * 1000);
              const validDate = Number.isFinite(date.getTime());
              const fullDate = validDate
                ? date.toLocaleString("zh-CN", { dateStyle: "full", timeStyle: "short" })
                : "时间未知";
              return (
                <Button
                  key={message.id}
                  type="button"
                  variant="ghost"
                  data-message-id={message.id}
                  disabled={!state.available}
                  aria-current={state.selectedId === message.id ? "true" : undefined}
                  aria-label={`${unread ? "未读" : "已读"}，${sender}，${subject}，${fullDate}，${message.body_cached ? "正文已缓存" : "正文未缓存"}`}
                  className={`message-row${unread ? " unread" : ""}${state.selectedId === message.id ? " selected" : ""}`}
                  onClick={(event) => actions.open(message.id, event.detail === 0)}
                >
                  <span className="row-top">
                    <strong title={sender}>
                      {unread && <span className="unread-dot" aria-hidden="true" />}
                      <span className="row-sender-text">{sender}</span>
                    </strong>
                    <time dateTime={validDate ? date.toISOString() : undefined} title={fullDate}>
                      {validDate
                        ? date.toLocaleDateString("zh-CN", { month: "short", day: "numeric" })
                        : "时间未知"}
                    </time>
                  </span>
                  <span className="row-subject" title={subject}>
                    {subject}
                  </span>
                  <span className="row-meta">
                    {unread && <span className="row-read-state">未读</span>}
                    <Badge
                      variant="outline"
                      className={message.body_cached ? "row-cache-cached" : "row-cache-missing"}
                      title={
                        message.body_cached
                          ? "正文已缓存，可离线阅读"
                          : "正文未缓存；联网后打开可下载"
                      }
                    >
                      {message.body_cached ? "已缓存" : "未缓存"}
                    </Badge>
                  </span>
                </Button>
              );
            })}
          </div>
        ))}
      </div>
      <Button
        id="more-button"
        className="mail-more"
        type="button"
        variant="outline"
        onFocus={revealControlFocus}
        hidden={!state.hasMore}
        disabled={!state.available || !state.canLoadMore}
        onClick={actions.more}
      >
        加载更多
      </Button>
    </>
  );
}

// One React root owns this complete subtree. The controller may read nodes and
// move focus, but updates content only through snapshots or clearSearch().
// Synchronous commits let the existing visibility tracker observe committed rows.
export function mountMailList(container: HTMLElement, actions: Actions, initial: Snapshot) {
  const root = createRoot(container);
  const ref: { current: SearchHandle | null } = { current: null };
  function update(state: Snapshot) {
    flushSync(() => root.render(<MailList state={state} actions={actions} ref={ref} />));
  }
  update(initial);
  return {
    update,
    clearSearch: () => flushSync(() => ref.current?.clear()),
    dispose: () => root.unmount(),
  };
}
