// Contextual layout experiments, intentionally absent from the production entry.
import { useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button } from "./components/ui/button";
import { Input } from "./components/ui/input";
import { createWorkspacePreview } from "./workspace-preview-model";
import { adjacentMessage, resolveShortcut } from "./keyboard-shortcuts";
import "./workspace-preview.css";

const directions = [
  {
    id: "split",
    label: "A · 并栏工作台",
    note: "列表与正文同时可见，适合连续处理。窄窗切换为单栏。",
    detail: "两行列表最小 64px · 正文 15px / 1.8 · 阅读标题 22px",
  },
  {
    id: "focus",
    label: "B · 专注阅读",
    note: "列表和正文各占整窗，留出舒展行宽；返回列表多一步。",
    detail: "两行列表最小 64px · 正文 16px / 1.9 · 阅读标题 26px",
  },
  {
    id: "stack",
    label: "C · 上下工作台",
    note: "上方快速扫描，下方阅读长信；同时可见的列表行较少。",
    detail: "宽窗单行列表最小 44px · 正文 15px / 1.8 · 阅读标题 22px",
  },
] as const;
type Direction = (typeof directions)[number];
export function mountWorkspaceComparison(
  root: HTMLElement,
  makePreview: typeof createWorkspacePreview = createWorkspacePreview,
) {
  const listeners = new AbortController();
  const on = { signal: listeners.signal };
  let disposed = false;
  root.innerHTML = `<header class="comparison-header"><div><p class="kicker">HEED / READING STUDY</p><h1>找到舒服的阅读节奏</h1><p>同一组虚构邮件，三种布局。搜索、打开、标记与返回都可以实际操作。</p></div>
  <div class="comparison-controls"><label>视图<select data-slot="select" id="comparison-view"><option value="all">并排比较</option><option value="split">A · 并栏工作台</option><option value="focus">B · 专注阅读</option><option value="stack">C · 上下工作台</option></select></label>
  <label>样张宽度<select data-slot="select" id="comparison-width"><option>1100</option><option>720</option><option>900</option><option>1440</option><option>360</option></select></label>
  <label>样张高度<select data-slot="select" id="comparison-height"><option>760</option><option>500</option><option>380</option></select></label>
  <button data-slot="button" id="comparison-theme" type="button" aria-pressed="false">深色</button></div></header>
  <p class="comparison-note">工程布局比较，尚非盲设计或选定基线。离线合成数据；已读只模拟本地待提交，不连接邮箱。每个样张独立，重置只影响该样张。</p>
  <div class="comparison-strip" tabindex="0" role="region" aria-label="布局样张，可横向滚动"></div>
  <p class="comparison-footnote">每个样张保持实际 CSS 尺寸，不缩图。并排区可横向滚动；单独查看可用上方「视图」。正文长文本自然换行，窄于 620px 时切换列表 / 阅读。</p>`;
  const strip = root.querySelector<HTMLDivElement>(".comparison-strip")!;
  const disposers: (() => void)[] = [];

  function mountCandidate(host: HTMLElement, direction: Direction) {
    const reactRoot = createRoot(host);
    let disposed = false,
      reading = false,
      compact = false;
    const fixture = makePreview(render, (_id, keyboard) => {
      render();
      if (keyboard) host.querySelector<HTMLElement>(".sample-body")?.focus();
    });
    function back() {
      reading = false;
      render();
      const selected = fixture.mail.snapshot().selected?.id;
      const button = [...host.querySelectorAll<HTMLButtonElement>("[data-entry]")].find(
        (row) => row.dataset.entry === selected,
      );
      button?.focus({ preventScroll: true });
      button?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
    function open(id: string, keyboard: boolean) {
      reading = true;
      void fixture.mail.open(id, keyboard);
    }
    function Candidate() {
      const [draft, setDraft] = useState("");
      const composing = useRef(false);
      const snapshot = fixture.mail.snapshot(),
        { list, reader } = snapshot;
      const current = reader.message;
      return (
        <div
          className={`sample sample-${direction.id}`}
          data-reading={reading}
          data-compact={compact}
        >
          <header className="sample-toolbar">
            <a className="sample-brand" href="./workspace.html" aria-label="Heed 布局比较首页">
              heed<span aria-hidden="true">.</span>
            </a>
            <span className="sample-account">
              工作邮箱 <span className="sample-dot" aria-hidden="true" /> 离线样张
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="density-button"
              aria-pressed={compact}
              onClick={() => {
                compact = !compact;
                render();
              }}
            >
              {compact ? "标准密度" : "紧凑密度"}
            </Button>
          </header>
          <p className="sample-simulation">
            合成样张 · 仅内存，重置或刷新即丢失；不实际连接或提交。
          </p>
          <div className="sample-workspace">
            <section className="sample-list" aria-label={`${direction.label}邮件列表`}>
              <header className="sample-list-header">
                <div className="sample-list-title">
                  <h2>{list.query ? "搜索结果" : "收件箱"}</h2>
                  <span>{list.messages.length} 封</span>
                  <span className="sample-order">按时间</span>
                </div>
                <form
                  onSubmit={(event) => {
                    event.preventDefault();
                    if (composing.current) return;
                    reading = false;
                    void fixture.mail.search(draft);
                  }}
                >
                  <label className="visually-hidden" htmlFor={`${direction.id}-search`}>
                    搜索合成邮件
                  </label>
                  <Input
                    id={`${direction.id}-search`}
                    className="sample-search"
                    type="search"
                    placeholder="搜索本地邮件…"
                    value={draft}
                    onChange={(event) => setDraft(event.target.value)}
                    onCompositionStart={() => {
                      composing.current = true;
                    }}
                    onCompositionEnd={() => {
                      composing.current = false;
                    }}
                    onKeyDown={(event) => {
                      if (
                        composing.current ||
                        event.nativeEvent.isComposing ||
                        event.keyCode === 229
                      ) {
                        if (event.key === "Enter") event.preventDefault();
                        return;
                      }
                      if (event.key === "Escape") {
                        event.preventDefault();
                        setDraft("");
                        void fixture.mail.search("");
                      }
                    }}
                  />
                  <Button type="submit" variant="outline" size="sm">
                    搜索
                  </Button>
                </form>
                {list.query && (
                  <Button
                    className="clear-query"
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      setDraft("");
                      void fixture.mail.search("");
                    }}
                  >
                    清空「{list.query}」
                  </Button>
                )}
              </header>
              <div
                className="sample-rows"
                role="group"
                aria-label="邮件，j 和 k 移动焦点，Enter 打开"
              >
                {list.messages.map((message) => {
                  const unread = !message.flags.some((flag) => flag.toLowerCase() === "\\seen");
                  return (
                    <button
                      type="button"
                      className="sample-row"
                      key={message.id}
                      data-entry={message.id}
                      data-unread={unread}
                      aria-current={message.id === list.selectedId ? "true" : undefined}
                      onClick={(event) => open(message.id, event.detail === 0)}
                    >
                      <span
                        className="row-marker"
                        role="img"
                        aria-label={unread ? "未读" : "已读"}
                      />
                      <span className="row-sender">{message.sender}</span>
                      <time>
                        {new Date(message.internal_date * 1000).toLocaleTimeString("zh-CN", {
                          hour: "2-digit",
                          minute: "2-digit",
                          timeZone: "Asia/Shanghai",
                        })}
                      </time>
                      <span className="row-subject">{message.subject || "无主题"}</span>
                      <span className="row-cache">
                        {message.id === list.selectedId
                          ? "阅读中"
                          : !message.body_cached
                            ? "未缓存"
                            : ""}
                      </span>
                    </button>
                  );
                })}
                {list.status && (
                  <p className="sample-list-status" role="status">
                    {list.status}
                  </p>
                )}
              </div>
            </section>
            <section className="sample-reader" aria-label={`${direction.label}邮件阅读`}>
              <div className="sample-reader-tools">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="back-button"
                  onClick={back}
                >
                  ← 返回列表
                </Button>
                <span>纯文本阅读</span>
                <Button
                  className="sample-seen"
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={reader.seenDisabled}
                  onClick={() => void fixture.mail.markSeen()}
                >
                  {reader.seenLabel}
                </Button>
              </div>
              {current ? (
                <article className="sample-article" key={current.id}>
                  <header className="sample-reader-header">
                    <p className="reader-eyebrow">
                      {current.body_cached ? "已缓存 · 离线可读" : "正文未缓存"}
                    </p>
                    <h2>{current.subject || "无主题"}</h2>
                    <p className="sample-sender">{current.sender}</p>
                    <time>
                      {new Date(current.internal_date * 1000).toLocaleString("zh-CN", {
                        timeZone: "Asia/Shanghai",
                        dateStyle: "medium",
                        timeStyle: "short",
                      })}
                    </time>
                  </header>
                  {reader.operation && (
                    <div className="sample-operation" role="status">
                      <strong>模拟待提交 · 仅内存，不会实际重连提交。</strong>
                      <p>{reader.operation}</p>
                    </div>
                  )}
                  <div className="sample-body" tabIndex={0} role="region" aria-label="邮件正文">
                    {reader.body === "" ? "这封邮件的正文为空。" : reader.body}
                  </div>
                </article>
              ) : (
                <div className="sample-empty" tabIndex={0} role="status" aria-label="阅读提示">
                  <span aria-hidden="true">↗</span>
                  <h2>{reader.emptyTitle}</h2>
                  <p>
                    按 j / k 浏览，Enter 打开。
                    <br />
                    打开邮件不会自动标为已读。
                  </p>
                </div>
              )}
            </section>
          </div>
          {fixture.banner() && (
            <p className="sample-error" role="alert">
              {fixture.banner()}
            </p>
          )}
          <footer className="sample-footer">
            <span>/ 搜索 · j k 浏览 · Enter 打开 · Esc 返回</span>
            <span>合成 · {fixture.diagnostics().events.length} 次打开</span>
          </footer>
        </div>
      );
    }
    function render() {
      if (!disposed) flushSync(() => reactRoot.render(<Candidate />));
    }
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement;
      const action = resolveShortcut(event, {
        editable: Boolean(target.closest("input,textarea,select,[contenteditable=true]")),
        search: target.matches(".sample-search"),
        modal: false,
        ready: true,
      });
      if (action === "search") {
        event.preventDefault();
        reading = false;
        render();
        host.querySelector<HTMLInputElement>(".sample-search")?.focus();
      }
      if ((action === "next" || action === "previous") && target.closest(".sample-list")) {
        event.preventDefault();
        const rows = [...host.querySelectorAll<HTMLButtonElement>("[data-entry]")];
        const id = adjacentMessage(
          rows.map((row) => row.dataset.entry!),
          target.closest<HTMLElement>("[data-entry]")?.dataset.entry ?? null,
          action === "next" ? 1 : -1,
        );
        rows.find((row) => row.dataset.entry === id)?.focus();
      }
      if (action === "back" && !target.matches("input,select")) {
        event.preventDefault();
        back();
      }
    };
    host.addEventListener("keydown", onKey);
    render();
    void fixture.mail.start();
    return () => {
      if (disposed) return;
      disposed = true;
      fixture.dispose();
      host.removeEventListener("keydown", onKey);
      reactRoot.unmount();
    };
  }

  for (const direction of directions) {
    const card = document.createElement("section");
    card.className = "sample-card";
    card.dataset.direction = direction.id;
    const heading = document.createElement("header");
    heading.className = "sample-caption";
    const title = document.createElement("h2");
    title.textContent = direction.label;
    const note = document.createElement("p");
    note.textContent = direction.note;
    const detail = document.createElement("p");
    detail.className = "sample-spec";
    detail.textContent = direction.detail;
    const actions = document.createElement("div");
    actions.className = "sample-caption-actions";
    const link = document.createElement("a");
    link.href = `?layout=${direction.id}`;
    link.textContent = "单独查看";
    const reset = document.createElement("button");
    reset.type = "button";
    reset.textContent = "重置此样张";
    const host = document.createElement("div");
    host.className = "sample-host";
    actions.append(link, reset);
    heading.append(title, note, detail, actions);
    card.append(heading, host);
    strip.append(card);
    let dispose = mountCandidate(host, direction);
    reset.addEventListener(
      "click",
      () => {
        dispose();
        dispose = mountCandidate(host, direction);
      },
      on,
    );
    disposers.push(() => dispose());
  }
  const view = root.querySelector<HTMLSelectElement>("#comparison-view")!;
  function selectView() {
    for (const card of root.querySelectorAll<HTMLElement>(".sample-card"))
      card.hidden = view.value !== "all" && card.dataset.direction !== view.value;
  }
  const selected = new URLSearchParams(location.search).get("layout");
  if (directions.some((direction) => direction.id === selected)) view.value = selected!;
  view.addEventListener("change", selectView, on);
  selectView();
  for (const dimension of ["width", "height"]) {
    const input = root.querySelector<HTMLSelectElement>(`#comparison-${dimension}`)!;
    input.addEventListener(
      "change",
      () => root.style.setProperty(`--sample-${dimension}`, `${input.value}px`),
      on,
    );
  }
  const themeButton = root.querySelector<HTMLButtonElement>("#comparison-theme")!;
  themeButton.addEventListener(
    "click",
    () => {
      const dark = document.documentElement.dataset.theme !== "dark";
      document.documentElement.dataset.theme = dark ? "dark" : "light";
      themeButton.setAttribute("aria-pressed", String(dark));
      themeButton.textContent = dark ? "浅色" : "深色";
    },
    on,
  );
  function dispose() {
    if (disposed) return;
    disposed = true;
    listeners.abort();
    for (const dispose of disposers) dispose();
  }
  window.addEventListener("pagehide", dispose, { once: true, ...on });
  return dispose;
}
