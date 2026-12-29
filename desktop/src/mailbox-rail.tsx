import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { Badge } from "./components/ui/badge";
import { Button } from "./components/ui/button";
import type { MailboxSummary } from "./mail-controller";
import { loadSavedViews, type MailView } from "./mail-views";

export type MailboxRailState = {
  open: boolean;
  mailboxes: readonly MailboxSummary[];
  selectedKey: string;
  views?: readonly MailView[];
  selectedViewId?: string;
};

function InboxIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0"
    >
      <path d="M2.5 9.5h3.2l1.1 1.8h2.4l1.1-1.8h3.2" />
      <rect x="2.5" y="3" width="11" height="10" rx="2" />
    </svg>
  );
}

function FolderIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="size-3.5 shrink-0"
    >
      <path d="M2.25 4.75a1.5 1.5 0 0 1 1.5-1.5h2.7l1.3 1.5h4.5a1.5 1.5 0 0 1 1.5 1.5v5.5a1.5 1.5 0 0 1-1.5 1.5h-8.5a1.5 1.5 0 0 1-1.5-1.5z" />
    </svg>
  );
}

function MailboxRail({
  state,
  onSelect,
  onSelectView,
}: {
  state: MailboxRailState;
  onSelect: (key: string) => void;
  onSelectView?: (view: MailView) => void;
}) {
  if (!state.open || state.mailboxes.length === 0) return null;
  const totalUnread = state.mailboxes.reduce((sum, item) => sum + item.unread_count, 0);
  const views = state.views ?? loadSavedViews();
  return (
    <nav className="mailbox-rail-nav" aria-label="视图与邮箱文件夹">
      {onSelectView && views.length > 0 && (
        <>
          <p className="mailbox-rail-heading">视图</p>
          <div className="mailbox-rail-list">
            {views.map((view) => {
              const active = state.selectedViewId === view.id;
              return (
                <Button
                  key={view.id}
                  type="button"
                  variant={active ? "secondary" : "ghost"}
                  size="sm"
                  className="mailbox-rail-item"
                  aria-current={active ? "page" : undefined}
                  onClick={() => onSelectView(view)}
                >
                  <span className="mailbox-rail-label">
                    <span
                      aria-hidden="true"
                      className="size-2 shrink-0 rounded-full"
                      style={{ backgroundColor: view.color }}
                    />
                    <span className="mailbox-rail-name">{view.name}</span>
                  </span>
                </Button>
              );
            })}
          </div>
        </>
      )}
      <p className="mailbox-rail-heading">邮箱</p>
      <div className="mailbox-rail-list">
        <Button
          type="button"
          variant={state.selectedKey === "" ? "secondary" : "ghost"}
          size="sm"
          className="mailbox-rail-item"
          aria-current={state.selectedKey === "" ? "page" : undefined}
          onClick={() => onSelect("")}
        >
          <span className="mailbox-rail-label">
            <InboxIcon />
            <span>全部邮箱</span>
          </span>
          {totalUnread > 0 && (
            <Badge variant="secondary" className="mailbox-rail-count">
              {totalUnread}
            </Badge>
          )}
        </Button>
        {state.mailboxes.map((item) => {
          const key = `${item.account_id}\0${item.mailbox}`;
          const active = state.selectedKey === key;
          const isInbox = item.mailbox.toLowerCase() === "inbox";
          return (
            <Button
              key={key}
              type="button"
              variant={active ? "secondary" : "ghost"}
              size="sm"
              className="mailbox-rail-item"
              aria-current={active ? "page" : undefined}
              title={item.mailbox}
              onClick={() => onSelect(key)}
            >
              <span className="mailbox-rail-label">
                {isInbox ? <InboxIcon /> : <FolderIcon />}
                <span className="mailbox-rail-name">{item.mailbox}</span>
              </span>
              {item.unread_count > 0 && (
                <Badge variant="secondary" className="mailbox-rail-count">
                  {item.unread_count}
                </Badge>
              )}
            </Button>
          );
        })}
      </div>
    </nav>
  );
}

export function mountMailboxRail(
  container: HTMLElement,
  initial: MailboxRailState,
  onSelect: (key: string) => void,
  onSelectView?: (view: MailView) => void,
) {
  const root = createRoot(container);
  let state = initial;
  let disposed = false;
  function render() {
    if (disposed) return;
    container.hidden = !state.open || state.mailboxes.length === 0;
    flushSync(() =>
      root.render(<MailboxRail state={state} onSelect={onSelect} onSelectView={onSelectView} />),
    );
  }
  render();
  return {
    update(next: Partial<MailboxRailState>) {
      state = { ...state, ...next };
      render();
    },
    snapshot: () => state,
    dispose() {
      disposed = true;
      root.unmount();
    },
  };
}
