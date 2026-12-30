import { useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { Badge } from "./components/ui/badge";
import { Dialog, DialogContent, DialogTitle } from "./components/ui/dialog";
import { Input } from "./components/ui/input";
import "./command-palette.css";

export type CommandItem = {
  id: string;
  group: string;
  label: string;
  keywords?: string;
  badge?: string;
  shortcut?: string;
  disabled?: boolean;
  run: () => void;
};

const emptyItems: readonly CommandItem[] = [];

function CommandPalette({
  open,
  items,
  onClose,
}: {
  open: boolean;
  items: readonly CommandItem[];
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items.filter((item) => !item.disabled);
    return items.filter((item) => {
      if (item.disabled) return false;
      const haystack = `${item.group} ${item.label} ${item.keywords ?? ""}`.toLowerCase();
      return haystack.includes(q);
    });
  }, [items, query]);

  const safeIndex = filtered.length === 0 ? -1 : Math.min(activeIndex, filtered.length - 1);

  useEffect(() => {
    if (open) {
      queueMicrotask(() => inputRef.current?.focus());
    }
  }, [open]);

  useEffect(() => {
    if (!open || safeIndex < 0) return;
    listRef.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [open, safeIndex]);

  function handleClose() {
    setQuery("");
    setActiveIndex(0);
    onClose();
  }

  function execute(item: CommandItem) {
    handleClose();
    queueMicrotask(() => item.run());
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) handleClose();
      }}
    >
      <DialogContent
        id="command-palette-dialog"
        className="command-palette-content"
        aria-label="命令面板"
      >
        <DialogTitle className="sr-only">命令面板</DialogTitle>
        <div className="command-palette-search">
          <Input
            ref={inputRef}
            type="search"
            value={query}
            placeholder="输入命令、邮箱或主题操作…"
            aria-label="搜索命令"
            onChange={(event) => {
              setQuery(event.currentTarget.value);
              setActiveIndex(0);
            }}
            onKeyDown={(event) => {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                if (filtered.length > 0) setActiveIndex((i) => (i + 1) % filtered.length);
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                if (filtered.length > 0)
                  setActiveIndex((i) => (i - 1 + filtered.length) % filtered.length);
              } else if (event.key === "Enter" && safeIndex >= 0 && filtered[safeIndex]) {
                event.preventDefault();
                execute(filtered[safeIndex]);
              }
            }}
          />
        </div>
        <div ref={listRef} className="command-palette-list" role="listbox" aria-label="可用命令">
          {filtered.length === 0 ? (
            <p className="command-palette-empty">没有匹配的命令。</p>
          ) : (
            filtered.map((item, index) => {
              const showGroup = index === 0 || filtered[index - 1]?.group !== item.group;
              const active = index === safeIndex;
              return (
                <div key={item.id}>
                  {showGroup && <p className="command-palette-group">{item.group}</p>}
                  <button
                    type="button"
                    role="option"
                    aria-selected={active}
                    className={`command-palette-item${active ? " active" : ""}`}
                    onMouseEnter={() => setActiveIndex(index)}
                    onClick={() => execute(item)}
                  >
                    <span className="command-palette-label">{item.label}</span>
                    <span className="command-palette-right">
                      {item.badge && (
                        <Badge variant="secondary" className="command-palette-badge">
                          {item.badge}
                        </Badge>
                      )}
                      {item.shortcut && <kbd className="command-palette-kbd">{item.shortcut}</kbd>}
                    </span>
                  </button>
                </div>
              );
            })
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function mountCommandPalette(
  container: HTMLElement,
  getItems: () => readonly CommandItem[],
) {
  const host = document.createElement("div");
  host.className = "heed-components";
  container.append(host);
  const root = createRoot(host);
  let disposed = false;
  let open = false;
  let returnFocus: HTMLElement | null = null;

  function render() {
    if (disposed) return;
    flushSync(() =>
      root.render(
        <CommandPalette open={open} items={open ? getItems() : emptyItems} onClose={close} />,
      ),
    );
  }

  function close() {
    if (!open) return;
    open = false;
    render();
    if (
      returnFocus?.isConnected &&
      !document.querySelector('dialog[open], [data-slot="dialog-content"][data-open]')
    ) {
      returnFocus.focus();
    }
  }

  function openPalette() {
    if (
      disposed ||
      open ||
      document.querySelector('dialog[open], [data-slot="dialog-content"][data-open]')
    ) {
      return;
    }
    returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    open = true;
    render();
  }

  render();
  return {
    open: openPalette,
    close,
    toggle() {
      if (open) close();
      else openPalette();
    },
    isOpen: () => open,
    dispose() {
      disposed = true;
      root.unmount();
      host.remove();
    },
  };
}
