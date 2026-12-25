import { useImperativeHandle, useLayoutEffect, useRef, useEffect, useState, type Ref } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button } from "./components/ui/button";
import { Checkbox } from "./components/ui/checkbox";
import { Disclosure } from "./components/ui/collapsible";
import type { ReaderState } from "./mail-workspace";
export type { ReaderState } from "./mail-workspace";
import "./mail-reader.css";
import { AnalysisPanel } from "./analysis-panel";
import { ConversationPanel } from "./conversation-panel";
import { InsightsPanel } from "./insights-panel";
import { ReplyDraftPanel } from "./reply-draft-panel";
import { createContentController } from "./content-controller";
import type { CoreClient, DesktopClient } from "./generated/core-api";

type RenderedMessageHtml = {
  has_html: boolean;
  html: string | null;
  inline_images_inlined: number;
  remote_urls_blocked: number;
  fidelity: string;
};

function ContentPanel({
  entry,
  client,
  allowed,
}: {
  entry: string;
  client: DesktopClient;
  allowed: (method: string) => boolean;
}) {
  const [attachments, setAttachments] = useState<string[]>([]);
  const [inspectorTab, setInspectorTab] = useState<"insights" | "summary" | "question">("insights");
  const [, redraw] = useState(0);
  const [controller] = useState(() => createContentController(client, () => redraw((n) => n + 1)));
  useEffect(() => {
    controller.select(entry);
  }, [entry, controller]);
  useEffect(() => () => controller.dispose(), [controller]);
  const content = controller.snapshot();
  if (content.entry !== entry) return null;
  return (
    <section className="reader-section-card" aria-label="本地内容与分析">
      <div className="reader-section-header">
        <h3>本地附件与内容分析</h3>
        <div className="reader-action-row">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={content.loading || !allowed("get_content_manifest")}
            onClick={() => {
              setAttachments([]);
              controller.invalidateEvidence();
              void controller.refresh();
            }}
          >
            查看本地附件文本
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={!allowed("cancel_index_jobs")}
            onClick={() => {
              void controller.cancelJobs();
            }}
          >
            停止全部本地索引任务
          </Button>
        </div>
      </div>
      <p className="reader-section-status" role="status">
        {content.loading
          ? "正在读取…"
          : content.error ||
            (content.manifest
              ? `提取状态：${content.manifest.coverage.state} · 版本：${content.manifest.coverage.freshness} · 仅缓存内容，远程完整性未知`
              : "")}
      </p>
      {content.manifest && content.manifest.attachments.length > 0 && (
        <div className="reader-attachment-list">
          {content.manifest.attachments.map((a) => (
            <div key={a.id} className="reader-attachment-item">
              <span className="reader-attachment-name">
                {a.filename || "未命名附件"}
                <span className="reader-attachment-meta"> · {a.extraction}</span>
              </span>
              <Button
                type="button"
                variant="outline"
                size="xs"
                disabled={
                  content.loading ||
                  Boolean(content.downloadingId) ||
                  !allowed("read_attachment") ||
                  content.manifest?.source_version === undefined
                }
                onClick={() => {
                  void controller.downloadAttachment(a.id, a.filename);
                }}
              >
                {content.downloadingId === a.id ? "保存中…" : "保存"}
              </Button>
            </div>
          ))}
        </div>
      )}
      {content.manifest && content.manifest.documents.some((d) => d.kind === "attachment_text") && (
        <div className="reader-action-row">
          {content.manifest.documents
            .filter((d) => d.kind === "attachment_text")
            .map((d) => (
              <Button
                key={d.id}
                type="button"
                variant="outline"
                size="sm"
                disabled={content.loading}
                onClick={() => {
                  void controller.read(d.id);
                }}
              >
                {d.page_number ? `第 ${d.page_number} 页` : "附件文本"}
                {d.section_label ? ` · ${d.section_label}` : ""} · {d.part_key}
              </Button>
            ))}
        </div>
      )}
      {content.manifest && allowed("get_message_evidence") && (
        <fieldset className="reader-evidence-box" disabled={content.loading}>
          <legend>分析证据预览</legend>
          <p>正文始终包含；仅包含勾选的附件文本。此预览不生成摘要。</p>
          {content.manifest.attachments.map((a) => {
            const checkboxId = `evidence-attachment-${a.id}`;
            return (
              <div key={a.id} className="reader-evidence-option">
                <Checkbox
                  id={checkboxId}
                  checked={attachments.includes(a.id)}
                  onCheckedChange={(checked) => {
                    const isChecked = checked === true;
                    setAttachments((previous) =>
                      isChecked ? [...previous, a.id] : previous.filter((id) => id !== a.id),
                    );
                    controller.invalidateEvidence();
                  }}
                />
                <label htmlFor={checkboxId}>
                  {a.filename || "未命名附件"} · {a.extraction}
                </label>
              </div>
            );
          })}
          {content.manifest.source_version === undefined && (
            <p>当前邮件没有可用的缓存来源；提取状态：{content.manifest.coverage.state}。</p>
          )}
          <Button
            type="button"
            variant="outline"
            disabled={content.manifest.source_version === undefined}
            onClick={() => {
              void controller.prepareEvidence(attachments);
            }}
          >
            预览正文与所选附件证据
          </Button>
        </fieldset>
      )}
      {content.manifest && (
        <Disclosure
          label="分析与洞察"
          variant="outline"
          size="sm"
          className="reader-analysis-disclosure"
        >
          <div className="reader-inspector">
            <div className="reader-inspector-tabs" role="tablist" aria-label="分析功能切换">
              {(
                [
                  ["insights", "要点提取"],
                  ["summary", "AI 摘要"],
                  ["question", "邮件问答"],
                ] as const
              ).map(([tabKey, tabLabel]) => (
                <Button
                  key={tabKey}
                  type="button"
                  role="tab"
                  aria-selected={inspectorTab === tabKey}
                  variant={inspectorTab === tabKey ? "secondary" : "ghost"}
                  size="xs"
                  onClick={() => setInspectorTab(tabKey)}
                >
                  {tabLabel}
                </Button>
              ))}
            </div>
            {inspectorTab === "insights" && (
              <InsightsPanel
                key={JSON.stringify([
                  "insights",
                  entry,
                  content.manifest.source_version,
                  [...attachments].sort(),
                ])}
                entry={entry}
                version={content.manifest.source_version}
                attachments={attachments}
                client={client}
                allowed={allowed}
                openSource={(document, offset, version) => {
                  void controller.read(document, offset, version);
                }}
              />
            )}
            {inspectorTab === "summary" && (
              <AnalysisPanel
                key={JSON.stringify([
                  entry,
                  content.manifest.source_version,
                  [...attachments].sort(),
                ])}
                entry={entry}
                version={content.manifest.source_version}
                attachments={attachments}
                client={client}
                allowed={allowed}
                openSource={(passage, version) => {
                  void controller.read(passage.document_id, passage.locator.start, version);
                }}
              />
            )}
            {inspectorTab === "question" && (
              <AnalysisPanel
                task="question"
                key={JSON.stringify([
                  "question",
                  entry,
                  content.manifest.source_version,
                  [...attachments].sort(),
                ])}
                entry={entry}
                version={content.manifest.source_version}
                attachments={attachments}
                client={client}
                allowed={allowed}
                openSource={(passage, version) => {
                  void controller.read(passage.document_id, passage.locator.start, version);
                }}
              />
            )}
          </div>
        </Disclosure>
      )}

      {content.evidence && (
        <section aria-label="分析证据预览结果">
          <p>
            证据包 {content.evidence.packet_id} · 资料库 {content.evidence.profile_id} · 来源{" "}
            {content.evidence.source_id ?? "未缓存"} · 解析器{" "}
            {content.evidence.parser_version ?? "未知"}
          </p>
          <p>
            来源版本 {content.evidence.source_version} ·{" "}
            {content.evidence.coverage.selected_text_complete
              ? "所选缓存文本已完整包含"
              : "所选文本未完整包含"}{" "}
            · 提取状态 {content.evidence.coverage.extraction.state} · 远程完整性未知
          </p>
          {content.evidence.passages.map((p) => (
            <div key={p.id}>
              <Button
                type="button"
                variant="outline"
                disabled={content.loading || !allowed("read_document")}
                onClick={() => {
                  const sourceVersion = content.evidence?.source_version ?? undefined;
                  void controller.read(p.document_id, p.locator.start, sourceVersion);
                }}
              >
                {p.kind === "body" ? "正文" : "附件"}
                {p.locator.page_number ? ` · 第 ${p.locator.page_number} 页` : ""}
                {p.locator.section_label ? ` · ${p.locator.section_label}` : ""} · 字符{" "}
                {p.locator.start}–{p.locator.end}
              </Button>
              <pre className="reader-source-text">{p.text}</pre>
            </div>
          ))}
          {content.evidence.omissions.length > 0 && (
            <p>
              未包含的文本：
              {content.evidence.omissions
                .map(
                  (o) =>
                    `${o.reason}${o.extraction ? ` (${o.extraction})` : ""}${o.omitted_chars !== null ? ` · ${o.omitted_chars} 字符` : ""}`,
                )
                .join("、")}
            </p>
          )}
        </section>
      )}
      {content.document && (
        <div role="region" aria-label="本地来源纯文本" tabIndex={0}>
          <p>
            来源版本 {content.document.source_version} ·{" "}
            {content.document.locator.page_number
              ? `第 ${content.document.locator.page_number} 页`
              : "文本"}
            {content.document.locator.section_label
              ? ` · ${content.document.locator.section_label}`
              : ""}{" "}
            · 字符 {content.document.offset}–{content.document.end_offset}
          </p>
          <pre className="reader-source-text">{content.document.text}</pre>
          {content.document.next_offset !== null && (
            <Button
              type="button"
              variant="outline"
              disabled={content.loading}
              onClick={() => {
                void controller.more();
              }}
            >
              继续读取来源
            </Button>
          )}
        </div>
      )}
    </section>
  );
}

type Handle = { closeDetails(): boolean };

function MailReader({
  state,
  seen,
  more,
  ref,
  contentClient,
  contentAllowed,
  openMember,
  accountId,
}: {
  state: ReaderState;
  seen: () => void;
  more: () => void;
  ref: Ref<Handle>;
  contentClient?: CoreClient;
  contentAllowed: (method: string) => boolean;
  openMember?: (entry: string) => void;
  accountId?: string | null;
}) {
  const article = useRef<HTMLElement>(null);
  const detailsTrigger = useRef<HTMLButtonElement>(null);
  const detailsPanel = useRef<HTMLDivElement>(null);
  const [detailsOpenFor, setDetailsOpenFor] = useState<string | null>(null);
  const detailsOpenRef = useRef<string | null>(null);
  const renderSeq = useRef(0);
  const [htmlPreview, setHtmlPreview] = useState<{
    entry: string;
    mode: "text" | "html";
    data: RenderedMessageHtml | null;
    loading: boolean;
    error: string;
  }>({ entry: "", mode: "text", data: null, loading: false, error: "" });
  useEffect(
    () => () => {
      ++renderSeq.current;
    },
    [],
  );
  const subject = state.message?.subject || "无主题";
  const sender = state.message?.sender || "未知发件人";
  const date = new Date((state.message?.internal_date ?? NaN) * 1000);
  const validDate = Number.isFinite(date.getTime());
  const dateText = validDate
    ? date.toLocaleString("zh-CN", { dateStyle: "medium", timeStyle: "short" })
    : "时间未知";
  const messageId = state.message?.id;
  const detailsOpen = Boolean(messageId && detailsOpenFor === messageId);
  function updateDetailsOpen(next: boolean) {
    const target = next && messageId ? messageId : null;
    detailsOpenRef.current = target;
    setDetailsOpenFor(target);
  }
  useImperativeHandle(
    ref,
    () => ({
      closeDetails() {
        if (!messageId || detailsOpenRef.current !== messageId) return false;
        detailsOpenRef.current = null;
        flushSync(() => setDetailsOpenFor(null));
        detailsTrigger.current?.focus();
        return true;
      },
    }),
    [messageId],
  );
  const canRenderHtml = Boolean(
    messageId && contentClient && contentAllowed("get_rendered_message"),
  );
  const activeHtml = messageId && htmlPreview.entry === messageId ? htmlPreview : null;
  const viewMode = activeHtml?.mode ?? "text";
  async function showHtmlPreview() {
    if (!messageId || !contentClient || !contentAllowed("get_rendered_message")) return;
    if (activeHtml?.data !== undefined && activeHtml.data !== null) {
      setHtmlPreview({ ...activeHtml, mode: "html" });
      return;
    }
    const token = ++renderSeq.current;
    setHtmlPreview({ entry: messageId, mode: "html", data: null, loading: true, error: "" });
    try {
      const result = await contentClient("get_rendered_message", { id: messageId });
      if (renderSeq.current !== token) return;
      setHtmlPreview({ entry: messageId, mode: "html", data: result, loading: false, error: "" });
    } catch (error) {
      if (renderSeq.current !== token) return;
      setHtmlPreview({
        entry: messageId,
        mode: "html",
        data: null,
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }
  useLayoutEffect(() => {
    if (messageId === undefined) return;
    if (detailsPanel.current) detailsPanel.current.scrollTop = 0;
    if (article.current?.parentElement) article.current.parentElement.scrollTop = 0;
  }, [messageId]);
  return (
    <>
      <div id="reader-empty" className="reader-empty" role="status" hidden={Boolean(state.message)}>
        <div className="empty-symbol" aria-hidden="true">
          <svg
            aria-hidden="true"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinecap="round"
            strokeLinejoin="round"
            className="mx-auto size-10 opacity-45"
          >
            <rect x="3" y="5" width="18" height="14" rx="2.5" />
            <path d="m4 7 8 6 8-6" />
          </svg>
        </div>
        <h2>{state.emptyTitle}</h2>
        <p>{state.emptyText}</p>
        <div className="reader-empty-hints" aria-hidden="true">
          <span>
            <kbd>j</kbd>/<kbd>k</kbd> 切换
          </span>
          <span>
            <kbd>Enter</kbd> 打开
          </span>
          <span>
            <kbd>/</kbd> 搜索
          </span>
          <span>
            <kbd>⌘K</kbd> 命令面板
          </span>
        </div>
      </div>
      <article
        ref={article}
        id="reader"
        className="reader"
        hidden={!state.message}
        aria-labelledby="reader-subject"
      >
        <header className="reader-header">
          <div className="reader-tools">
            <Disclosure
              open={detailsOpen}
              onOpenChange={updateDetailsOpen}
              className="reader-details"
              variant="ghost"
              size="sm"
              triggerId="reader-details-trigger"
              triggerRef={detailsTrigger}
              label="邮件详情"
            >
              <div
                ref={detailsPanel}
                className="reader-details-panel"
                tabIndex={0}
                role="region"
                aria-labelledby="reader-details-trigger"
              >
                <dl>
                  <dt>主题</dt>
                  <dd id="reader-full-subject">{subject}</dd>
                  <dt>发件人</dt>
                  <dd id="reader-full-sender">{sender}</dd>
                  <dt>时间</dt>
                  <dd>{dateText}</dd>
                </dl>
              </div>
            </Disclosure>
            <Button
              id="seen-button"
              type="button"
              variant="outline"
              size="sm"
              disabled={state.seenDisabled}
              onClick={seen}
            >
              {state.seenLabel}
            </Button>
          </div>
          <h2 id="reader-subject">{subject}</h2>
          <div className="reader-sender-row">
            <span className="reader-avatar" aria-hidden="true">
              {sender.trim().slice(0, 1).toUpperCase() || "?"}
            </span>
            <div className="reader-sender-meta">
              <p id="reader-sender" className="reader-sender">
                {sender}
              </p>
              <time id="reader-date" dateTime={validDate ? date.toISOString() : undefined}>
                {dateText}
              </time>
            </div>
          </div>
        </header>
        <p id="operation-state" className="operation-state" role="status" hidden={!state.operation}>
          {state.operation}
        </p>
        {canRenderHtml && (
          <div className="reader-view-toggle" role="group" aria-label="正文显示模式">
            <Button
              type="button"
              variant={viewMode === "text" ? "secondary" : "ghost"}
              size="sm"
              aria-pressed={viewMode === "text"}
              onClick={() => {
                if (messageId)
                  setHtmlPreview((prev) =>
                    prev.entry === messageId
                      ? { ...prev, mode: "text" }
                      : { entry: messageId, mode: "text", data: null, loading: false, error: "" },
                  );
              }}
            >
              纯文本
            </Button>
            <Button
              type="button"
              variant={viewMode === "html" ? "secondary" : "ghost"}
              size="sm"
              aria-pressed={viewMode === "html"}
              onClick={() => {
                void showHtmlPreview();
              }}
            >
              HTML 预览
            </Button>
          </div>
        )}
        {viewMode === "html" ? (
          <div className="reader-html-preview" role="region" aria-label="邮件 HTML 预览">
            {activeHtml?.loading && <p role="status">正在加载 HTML 预览…</p>}
            {activeHtml?.error && <p role="status">HTML 预览失败：{activeHtml.error}</p>}
            {activeHtml?.data && !activeHtml.data.has_html && (
              <p role="status">本地暂无可渲染的 HTML 正文（请先缓存完整邮件）</p>
            )}
            {activeHtml?.data?.has_html && activeHtml.data.html && (
              <>
                {activeHtml.data.remote_urls_blocked > 0 && (
                  <p className="operation-state" role="status">
                    已拦截 {activeHtml.data.remote_urls_blocked} 个外链资源
                  </p>
                )}
                <iframe
                  className="reader-html-frame"
                  sandbox=""
                  referrerPolicy="no-referrer"
                  srcDoc={activeHtml.data.html}
                  title="邮件 HTML 预览"
                />
              </>
            )}
          </div>
        ) : (
          <div
            id="reader-body"
            className="reader-body"
            tabIndex={0}
            role="region"
            aria-label="邮件正文"
          >
            {state.message && state.body === "" ? "这封邮件的正文为空。" : state.body}
          </div>
        )}
        {viewMode === "text" && state.bodyPage?.truncated && (
          <div className="reader-continuation">
            <p role="status">
              已读取 {state.bodyPage.end_offset} / {state.bodyPage.total_chars} 字符
            </p>
            <Button
              type="button"
              variant="outline"
              disabled={state.bodyLoading || state.bodyUnavailable}
              onClick={more}
            >
              {state.bodyLoading ? "正在读取…" : "继续读取正文"}
            </Button>
          </div>
        )}
        {state.message && contentClient && (
          <ReplyDraftPanel
            entry={state.message.id}
            accountId={accountId ?? ""}
            sender={state.message.sender}
            subject={state.message.subject}
            originalBody={state.body ?? ""}
            client={contentClient}
            allowed={contentAllowed}
          />
        )}
        {state.message && contentClient && (
          <ConversationPanel
            key={JSON.stringify([state.message.id, state.bodyPage?.version])}
            entry={state.message.id}
            sourceVersion={state.bodyPage?.version}
            client={contentClient}
            allowed={contentAllowed}
            openMember={openMember}
          />
        )}
        {state.message && contentClient && (
          <ContentPanel
            key={state.message.id}
            entry={state.message.id}
            client={contentClient}
            allowed={contentAllowed}
          />
        )}
      </article>
    </>
  );
}

// The controller only supplies snapshots and actions. No read or Seen is
// triggered by mounting, status updates, metadata expansion or theme changes.
export function mountMailReader(
  container: HTMLElement,
  seen: () => void,
  initial: ReaderState,
  more: () => void = () => {},
  contentClient?: CoreClient,
  contentAllowed: (method: string) => boolean = () => true,
  openMember?: (entry: string) => void,
  accountId: () => string | null = () => null,
) {
  const root = createRoot(container);
  const ref: { current: Handle | null } = { current: null };
  let disposed = false;
  const update = (state: ReaderState) => {
    if (!disposed)
      flushSync(() =>
        root.render(
          <MailReader
            state={state}
            seen={seen}
            more={more}
            ref={ref}
            contentClient={contentClient}
            contentAllowed={contentAllowed}
            openMember={openMember}
            accountId={accountId()}
          />,
        ),
      );
  };
  update(initial);
  return {
    update,
    closeDetails: () => ref.current?.closeDetails() ?? false,
    dispose() {
      if (!disposed) {
        disposed = true;
        root.unmount();
      }
    },
  };
}
