import { useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button } from "./components/ui/button";
import { Disclosure } from "./components/ui/collapsible";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "./components/ui/dialog";
import { Input } from "./components/ui/input";
import { NativeSelect } from "./components/ui/native-select";
import { createIntelligenceController } from "./intelligence-controller";
import type { DesktopClient } from "./generated/core-api";
import "./intelligence-panel.css";

type Controller = ReturnType<typeof createIntelligenceController>;
function IntelligencePanel({
  controller,
  open,
  close,
}: {
  controller: Controller;
  open: boolean;
  close: () => void;
}) {
  const state = controller.snapshot();
  const source = controller.content.snapshot();
  const [directory, setDirectory] = useState("");
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState<"lexical" | "hybrid">("lexical");
  const [tab, setTab] = useState<"search" | "models">("search");
  const sourceRegion = useRef<HTMLDivElement>(null);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) close();
      }}
    >
      <DialogContent className="w-[min(54rem,calc(100vw-2rem))]">
        <DialogHeader>
          <DialogTitle id="intelligence-title">本地内容搜索与智能处理</DialogTitle>
          <Button type="button" variant="ghost" size="sm" onClick={close}>
            关闭
          </Button>
        </DialogHeader>
        <DialogBody className="intelligence-content">
          <div className="intelligence-tabs" role="tablist" aria-label="本地智能功能切换">
            <Button
              type="button"
              role="tab"
              aria-selected={tab === "search"}
              variant={tab === "search" ? "secondary" : "ghost"}
              size="sm"
              onClick={() => setTab("search")}
            >
              全文与语义搜索
            </Button>
            <Button
              type="button"
              role="tab"
              aria-selected={tab === "models"}
              variant={tab === "models" ? "secondary" : "ghost"}
              size="sm"
              onClick={() => setTab("models")}
            >
              本地模型与后台队列
            </Button>
          </div>

          {tab === "models" && (
            <div className="intelligence-tab-panel">
              <section className="intelligence-card" aria-labelledby="background-title">
                <div className="intelligence-card-header">
                  <h3 id="background-title">后台处理</h3>
                  <div className="intelligence-card-actions">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={
                        state.statusBusy ||
                        !state.background ||
                        !controller.allowed("set_background_indexing")
                      }
                      onClick={() => {
                        void controller.refresh(
                          state.background?.mode === "paused" ? "running" : "paused",
                        );
                      }}
                    >
                      {state.background?.mode === "paused" ? "恢复后台处理" : "暂停后台处理"}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={state.statusBusy}
                      onClick={() => {
                        void controller.refresh();
                      }}
                    >
                      刷新状态
                    </Button>
                  </div>
                </div>
                <p className="intelligence-status" role="status">
                  {state.statusBusy
                    ? "正在读取处理设置…"
                    : state.statusError ||
                      (state.background
                        ? `${state.background.mode === "paused" ? "已暂停" : "运行设置已启用"} · ${state.background.automatic_processing ? "此核心会自动处理缓存内容" : "此核心未启用自动处理"}`
                        : "当前核心未提供后台处理设置。")}
                </p>
                <p className="intelligence-note">
                  暂停会保存到当前资料库，正在运行的任务会完成；手动运行仍可执行。这里只处理已缓存内容。
                </p>
              </section>
              {(controller.allowed("get_analysis_status") ||
                controller.allowed("configure_analysis_model")) && (
                <section className="intelligence-card" aria-labelledby="analysis-model-title">
                  <h3 id="analysis-model-title">试验性本地分析模型</h3>
                  <p className="intelligence-note">
                    用于邮件摘要和问答。选择已安装的模型目录；此处只验证并配置本地文件，不下载模型，也不创建分析请求。
                  </p>
                  <p className="intelligence-status" role="status">
                    {state.statusBusy
                      ? "正在读取模型状态…"
                      : state.analysis?.configured_model
                        ? `当前模型：${state.analysis.configured_model.model_id}`
                        : state.analysis
                          ? "当前没有已配置的分析模型。"
                          : "模型状态尚未读取，请刷新状态。"}
                  </p>
                  {state.analysis && (
                    <p className="intelligence-note">
                      {state.analysis.permission_boundary === "linux_bubblewrap_required"
                        ? "执行要求 Linux bubblewrap 隔离；配置及每次执行都会校验模型与引擎文件。"
                        : state.analysis.permission_boundary === "apple_foundation_models"
                          ? `Apple Intelligence (AFM3)：${state.analysis.apple_intelligence?.explanation ?? "Runs on Apple Intelligence on this Mac. Nothing leaves it."}`
                          : state.analysis.apple_intelligence
                            ? `Apple Intelligence (AFM3) 不可用：${state.analysis.apple_intelligence.explanation}`
                            : "当前平台无法提供所需的隔离环境，不能执行本地分析。"}
                    </p>
                  )}
                  {controller.allowed("configure_analysis_model") &&
                    state.analysis?.apple_intelligence?.available && (
                      <div className="intelligence-afm-spotlight">
                        <div>
                          <strong>Apple Intelligence (AFM3)</strong>
                          <p className="intelligence-note">
                            在本机 Apple 芯片上运行端侧基础模型，邮件内容不会离开设备。
                          </p>
                        </div>
                        <Button
                          type="button"
                          variant="default"
                          size="sm"
                          disabled={state.modelBusy}
                          onClick={() => {
                            void controller.configureAnalysis("apple-foundation-models");
                          }}
                        >
                          一键启用 AFM3
                        </Button>
                      </div>
                    )}
                  {controller.allowed("configure_analysis_model") ? (
                    <form
                      className="setup-form"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void controller.configureAnalysis(directory);
                      }}
                    >
                      <label htmlFor="analysis-model-directory">
                        本地 GGUF 模型目录
                        <Input
                          id="analysis-model-directory"
                          type="text"
                          value={directory}
                          maxLength={4096}
                          placeholder="/绝对路径/模型目录"
                          autoComplete="off"
                          spellCheck={false}
                          disabled={state.modelBusy}
                          onChange={(event) => setDirectory(event.currentTarget.value)}
                          aria-describedby="analysis-directory-help"
                        />
                      </label>
                      <p id="analysis-directory-help" className="intelligence-note">
                        目录应包含 manifest.json、engine 和 model.gguf，可通过项目的
                        scripts/install-analysis-model.py
                        显式安装。配置会读取并验证这些文件，可能需要一些时间。
                      </p>
                      <Button
                        type="submit"
                        variant="outline"
                        size="sm"
                        disabled={!directory.trim() || state.modelBusy || state.queueBusy}
                      >
                        {state.modelBusy ? "正在验证模型…" : "验证并使用本地模型"}
                      </Button>
                    </form>
                  ) : (
                    <p className="intelligence-note">
                      当前核心不支持在图形界面配置模型；请使用 CLI 显式安装并配置。
                    </p>
                  )}
                  {state.modelMessage && (
                    <p className="intelligence-status" role="status">
                      {state.modelMessage}
                    </p>
                  )}
                  {state.analysis?.configured_model && (
                    <Disclosure label="当前模型与执行预算" variant="outline" size="sm">
                      <dl className="intelligence-model-details">
                        <dt>引擎版本</dt>
                        <dd>{state.analysis.configured_model.manifest.engine_revision}</dd>
                        <dt>模型版本</dt>
                        <dd>{state.analysis.configured_model.manifest.model_revision}</dd>
                        <dt>模板</dt>
                        <dd>{state.analysis.configured_model.manifest.template}</dd>
                        <dt>上下文 / 输出上限</dt>
                        <dd>
                          {state.analysis.configured_model.manifest.context_tokens} /{" "}
                          {state.analysis.configured_model.manifest.output_tokens} tokens
                        </dd>
                        <dt>线程 / 内存上限</dt>
                        <dd>
                          {state.analysis.configured_model.manifest.threads} /{" "}
                          {Math.round(
                            state.analysis.configured_model.manifest.memory_bytes / 1024 / 1024,
                          )}{" "}
                          MiB
                        </dd>
                        <dt>任务时限</dt>
                        <dd>{state.analysis.configured_model.manifest.deadline_seconds} 秒</dd>
                      </dl>
                    </Disclosure>
                  )}
                </section>
              )}
              {controller.allowed("get_analysis_status") && (
                <section className="intelligence-card" aria-labelledby="analysis-queue-title">
                  <div className="intelligence-card-header">
                    <h3 id="analysis-queue-title">试验性分析任务队列</h3>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={
                        state.queueBusy ||
                        state.modelBusy ||
                        !controller.allowed("run_analysis_jobs") ||
                        !state.analysis?.configured_model ||
                        (state.analysis.permission_boundary !== "linux_bubblewrap_required" &&
                          state.analysis.permission_boundary !== "apple_foundation_models")
                      }
                      onClick={() => {
                        void controller.runOneAnalysis();
                      }}
                    >
                      处理一个排队分析任务
                    </Button>
                  </div>
                  <p className="intelligence-note">
                    处理当前资料库最早的一个排队分析任务，可能来自其他邮件。不会创建新摘要或问答请求。
                    {state.analysis?.automatic_processing
                      ? "后台自动处理已启用。"
                      : "自动处理未启用；可以手动处理排队任务。"}
                  </p>
                  {state.queueMessage && (
                    <p className="intelligence-status" role="status">
                      {state.queueMessage}
                    </p>
                  )}
                </section>
              )}
            </div>
          )}

          {tab === "search" && (
            <div className="intelligence-tab-panel">
              <section className="intelligence-card" aria-labelledby="content-search-title">
                <h3 id="content-search-title">搜索正文与附件文本</h3>
                <p className="intelligence-note">
                  范围为当前资料库中已同步且已提取的邮件；不会下载附件。远程完整性未知。
                </p>
                <form
                  className="intelligence-search-form"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void controller.search(query, mode);
                  }}
                >
                  <label
                    className="intelligence-search-input-wrap"
                    htmlFor="intelligence-search-query"
                  >
                    <span className="sr-only">搜索内容</span>
                    <Input
                      id="intelligence-search-query"
                      type="search"
                      value={query}
                      placeholder="输入关键词或语义查询（支持邮件正文与附件）"
                      maxLength={4096}
                      onChange={(event) => setQuery(event.currentTarget.value)}
                    />
                  </label>
                  <label
                    className="intelligence-search-mode-wrap"
                    htmlFor="intelligence-search-mode"
                  >
                    <span className="sr-only">检索方式</span>
                    <NativeSelect
                      id="intelligence-search-mode"
                      value={mode}
                      onChange={(event) =>
                        setMode(event.currentTarget.value === "hybrid" ? "hybrid" : "lexical")
                      }
                    >
                      <option value="lexical">关键词</option>
                      <option value="hybrid" disabled={!controller.hybridAvailable()}>
                        关键词与语义混合
                      </option>
                    </NativeSelect>
                  </label>
                  <Button
                    type="submit"
                    variant="default"
                    disabled={
                      !query.trim() || state.searching || !controller.allowed("search_content")
                    }
                  >
                    {state.searching ? "搜索中…" : "搜索"}
                  </Button>
                </form>
                {!controller.hybridAvailable() && (
                  <p className="intelligence-note">
                    混合搜索需要此核心支持语义检索并已配置本地模型。
                  </p>
                )}
                {(state.searching || state.searchError || state.page) && (
                  <p className="intelligence-status" role="status">
                    {state.searching
                      ? "正在搜索…"
                      : state.searchError ||
                        (state.page
                          ? `已显示 ${state.page.items.length} 个结果；提取 ${state.page.meta.coverage.parsed_sources}/${state.page.meta.coverage.raw_sources} 个缓存来源，${state.page.meta.coverage.unsupported_parts} 个不支持的部分，${state.page.meta.coverage.truncated_documents} 个截断文档。${state.page.meta.coverage.freshness === "outdated" ? "部分索引已过期。" : ""}`
                          : "")}
                  </p>
                )}
                {state.page && state.page.items.length > 0 && (
                  <ul className="intelligence-results">
                    {state.page.items.map((hit) => (
                      <li className="intelligence-hit-card" key={`${hit.entry_id}:${hit.chunk_id}`}>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="intelligence-hit-title"
                          disabled={source.loading || !controller.allowed("read_document")}
                          onClick={() => {
                            void controller.content.openHit(hit).then(() => {
                              const region = sourceRegion.current;
                              const current = controller.content.snapshot();
                              if (
                                region?.closest(
                                  '[data-slot="dialog-content"][data-state="open"]',
                                ) &&
                                current.entry === hit.entry_id &&
                                current.document?.source_version === hit.source_version
                              ) {
                                region.focus();
                              }
                              return undefined;
                            });
                          }}
                        >
                          {hit.subject || "无主题"} · {hit.kind === "body" ? "正文" : "附件文本"}
                          {hit.locator.page_number ? ` · 第 ${hit.locator.page_number} 页` : ""}
                          {hit.locator.section_label ? ` · ${hit.locator.section_label}` : ""}
                        </Button>
                        <p className="intelligence-hit-meta">
                          {hit.sender} · {hit.account_id} / {hit.mailbox}
                        </p>
                        <p className="intelligence-hit-snippet">{hit.match.text}</p>
                      </li>
                    ))}
                  </ul>
                )}
                {state.page?.page.next_cursor && (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={state.searching}
                    onClick={() => {
                      void controller.search(state.query, state.mode, true);
                    }}
                  >
                    加载更多结果
                  </Button>
                )}
              </section>
              <div
                ref={sourceRegion}
                className={
                  source.document || source.loading || source.error
                    ? "intelligence-source-card"
                    : undefined
                }
                role="region"
                aria-label="搜索来源文本"
                tabIndex={0}
              >
                {(source.loading || source.error) && (
                  <p className="intelligence-status" role="status">
                    {source.loading ? "正在读取来源…" : source.error}
                  </p>
                )}
                {source.document && (
                  <>
                    <p className="intelligence-note">
                      来源版本 {source.document.source_version} ·{" "}
                      {source.document.locator.page_number
                        ? `第 ${source.document.locator.page_number} 页 · `
                        : ""}
                      {source.document.locator.section_label
                        ? `${source.document.locator.section_label} · `
                        : ""}
                      字符 {source.document.offset}–{source.document.end_offset}
                      {source.document.index_truncated ? " · 来源文本已截断" : ""}
                    </p>
                    <pre className="intelligence-source-pre">{source.document.text}</pre>
                    {source.document.next_offset !== null && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={source.loading}
                        onClick={() => {
                          void controller.content.more();
                        }}
                      >
                        继续读取来源
                      </Button>
                    )}
                  </>
                )}
              </div>
            </div>
          )}
        </DialogBody>
      </DialogContent>
    </Dialog>
  );
}

export function mountIntelligencePanel(container: HTMLElement, client: DesktopClient) {
  const host = document.createElement("div");
  host.className = "heed-components";
  container.append(host);
  const root = createRoot(host);
  let disposed = false;
  let open = false;
  let returnFocus: HTMLElement | null = null;
  const controller = createIntelligenceController(client, render);
  function close() {
    if (!open) return;
    open = false;
    controller.close();
    render();
    if (
      returnFocus?.isConnected &&
      !document.querySelector('dialog[open], [data-slot="dialog-content"][data-state="open"]')
    ) {
      returnFocus.focus();
    }
  }
  function render() {
    if (!disposed) {
      flushSync(() =>
        root.render(<IntelligencePanel controller={controller} open={open} close={close} />),
      );
    }
  }
  render();
  return {
    capabilities: (list: readonly string[]) => controller.capabilities(list),
    open() {
      if (
        disposed ||
        open ||
        document.querySelector('dialog[open], [data-slot="dialog-content"][data-state="open"]')
      ) {
        return;
      }
      returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      open = true;
      render();
      void controller.refresh();
    },
    dispose() {
      disposed = true;
      controller.dispose();
      root.unmount();
      host.remove();
    },
  };
}
