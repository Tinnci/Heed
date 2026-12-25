import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { Badge } from "./components/ui/badge";
import type { describeSync } from "./sync-status";

export type StatusBarState = {
  sync: ReturnType<typeof describeSync>;
  readOnly: boolean;
  coreVersion: string | null;
  updateStatus: string;
};

function StatusBar({ state }: { state: StatusBarState }) {
  return (
    <footer className="status-bar">
      <div className="status-bar-left">
        <span className="status-bar-status" title={state.sync.summary}>
          <span className="status-bar-dot" data-phase={state.sync.phase} aria-hidden="true" />
          <span className="status-bar-text">{state.sync.summary}</span>
        </span>
        {state.readOnly && (
          <Badge variant="outline" className="status-bar-badge">
            只读
          </Badge>
        )}
      </div>
      <div className="status-bar-right">
        {state.updateStatus && <span className="status-bar-meta">{state.updateStatus}</span>}
        {state.coreVersion && <span className="status-bar-meta">Core {state.coreVersion}</span>}
      </div>
    </footer>
  );
}

export function mountStatusBar(
  container: HTMLElement,
  initial: StatusBarState,
  _actions?: { onSync?: () => void; onShortcuts?: () => void },
) {
  const root = createRoot(container);
  let state = initial;
  let disposed = false;
  function render() {
    if (!disposed) {
      flushSync(() => root.render(<StatusBar state={state} />));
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
