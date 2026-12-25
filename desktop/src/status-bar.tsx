import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { Badge } from "./components/ui/badge";
import { Button } from "./components/ui/button";
import type { describeSync } from "./sync-status";

export type StatusBarState = {
  sync: ReturnType<typeof describeSync>;
  readOnly: boolean;
  coreVersion: string | null;
  updateStatus: string;
};

function StatusBar({
  state,
  onSync,
  onShortcuts,
}: {
  state: StatusBarState;
  onSync: () => void;
  onShortcuts: () => void;
}) {
  return (
    <footer className="status-bar" aria-label="状态栏">
      <div className="status-bar-left">
        <Button
          type="button"
          variant="ghost"
          size="xs"
          className="status-bar-item"
          onClick={onSync}
          title={state.sync.summary}
        >
          <span className="status-bar-dot" data-phase={state.sync.phase} aria-hidden="true" />
          <span className="status-bar-text">{state.sync.summary}</span>
        </Button>
        {state.readOnly && (
          <Badge variant="outline" className="status-bar-badge">
            只读
          </Badge>
        )}
      </div>
      <div className="status-bar-right">
        {state.updateStatus && <span className="status-bar-meta">{state.updateStatus}</span>}
        {state.coreVersion && <span className="status-bar-meta">Core {state.coreVersion}</span>}
        <Button
          type="button"
          variant="ghost"
          size="xs"
          className="status-bar-item"
          onClick={onShortcuts}
        >
          快捷键 ?
        </Button>
      </div>
    </footer>
  );
}

export function mountStatusBar(
  container: HTMLElement,
  initial: StatusBarState,
  actions: { onSync: () => void; onShortcuts: () => void },
) {
  const root = createRoot(container);
  let state = initial;
  let disposed = false;
  function render() {
    if (!disposed) {
      flushSync(() =>
        root.render(
          <StatusBar state={state} onSync={actions.onSync} onShortcuts={actions.onShortcuts} />,
        ),
      );
    }
  }
  render();
  return {
    update(next: Partial<StatusBarState>) {
      state = { ...state, ...next };
      render();
    },
    dispose() {
      disposed = true;
      root.unmount();
    },
  };
}
