import { useEffect, useId, useState } from "react";
import { Button } from "./components/ui/button";
import { Textarea } from "./components/ui/textarea";
import { createAnalysisController } from "./analysis-controller";
import type { DesktopClient, EvidencePassage } from "./generated/core-api";

export function AnalysisPanel({
  entry,
  version,
  attachments,
  client,
  allowed,
  openSource,
  task = "summary",
}: {
  task?: "summary" | "question";
  entry: string;
  version: number | undefined;
  attachments: readonly string[];
  client: DesktopClient;
  allowed: (method: string) => boolean;
  openSource: (passage: EvidencePassage, version: number) => void;
}) {
  const [question, setQuestion] = useState("");
  const questionId = useId();
  const label = task === "question" ? "邮件问答" : "邮件摘要";
  const [, redraw] = useState(0);
  const [controller] = useState(() =>
    createAnalysisController(client, allowed, () => redraw((n) => n + 1)),
  );
  useEffect(() => {
    controller.setScope(entry, version, attachments);
  }, [controller, entry, version, attachments]);
  useEffect(() => () => controller.dispose(), [controller]);
  const state = controller.snapshot();
  const result = state.result;
  const jobState = state.job?.state ?? state.receipt?.state;
  useEffect(() => {
    if (
      !state.receipt ||
      (jobState !== "queued" && jobState !== "running") ||
      state.cancelling ||
      state.refreshing
    )
      return undefined;
    const timer = window.setTimeout(() => {
      void controller.refreshJob();
    }, 2000);
    return () => window.clearTimeout(timer);
  }, [controller, state.receipt, jobState, state.cancelling, state.refreshing]);
  const jobLabels = {
    queued: "排队中",
    running: "处理中",
    succeeded: "已完成",
    failed: "失败",
    cancelled: "已取消",
    obsolete: "已过期",
  };
  if (
    !allowed("get_analysis_status") ||
    !allowed(task === "question" ? "answer_message" : "analyze_message")
  )
    return null;
  return (
    <section aria-label={label}>
      <h3>{label}</h3>
      <p>基于正文与勾选附件分段处理，并引用原文。请核对结果；更改附件选择不会取消已提交任务。</p>
      <Button
        type="button"
        variant="outline"
        disabled={state.statusBusy}
        onClick={() => {
          void controller.refreshStatus();
        }}
      >
        检查本地模型
      </Button>
      <p role="status">
        {state.statusBusy
          ? "正在检查…"
          : state.status
            ? controller.usable()
              ? `已配置本地模型${state.status.permission_boundary === "apple_foundation_models" ? " (Apple Intelligence AFM3)" : ""} · ${state.status.automatic_processing ? "后台会处理排队任务" : "自动处理未启用；在工具中手动处理一个排队任务"}`
              : state.status.apple_intelligence
                ? state.status.apple_intelligence.available
                  ? "Apple Intelligence (AFM3) 可用；请在工具面板中一键启用。"
                  : `摘要不可用：${state.status.apple_intelligence.explanation}`
                : "摘要不可用：需要通过 CLI 配置已验证模型，并具备 Linux 隔离环境。"
            : "请先检查本地摘要功能。"}
      </p>
      {task === "question" && (
        <label htmlFor={questionId}>
          问题
          <Textarea
            id={questionId}
            value={question}
            maxLength={1024}
            disabled={Boolean(state.requestId) || state.requesting}
            onChange={(event) => setQuestion(event.currentTarget.value)}
            placeholder="例如：附件里的预算是多少？谁负责下一步？"
          />
        </label>
      )}
      <Button
        type="button"
        variant="outline"
        disabled={
          version === undefined ||
          !controller.usable() ||
          state.requesting ||
          Boolean(state.receipt) ||
          (task === "question" && !question.trim())
        }
        onClick={() => {
          void (task === "question" ? controller.ask(question) : controller.request());
        }}
      >
        {state.requesting
          ? "正在提交…"
          : state.requestId && !state.receipt
            ? "重试同一请求"
            : task === "question"
              ? "提问并引用来源"
              : "生成邮件摘要"}
      </Button>
      {((state.requestId && !state.receipt && !state.requesting) ||
        (state.receipt && jobState !== "queued" && jobState !== "running")) && (
        <Button type="button" variant="outline" onClick={() => controller.newRequest()}>
          新{task === "question" ? "问题" : "摘要"}
        </Button>
      )}
      {state.requestId && <p>请求 {state.requestId}</p>}
      {state.receipt && (
        <>
          <p>
            任务 {state.receipt.job_id} · {jobState ? jobLabels[jobState] : ""}
            {state.job?.freshness === "stale" ? " · 来源或模型已变化" : ""}
            {state.job?.last_error ? ` · ${state.job.last_error}` : ""}
          </p>
          <Button
            type="button"
            variant="outline"
            disabled={state.refreshing || state.cancelling || !allowed("get_analysis_job")}
            onClick={() => {
              void controller.refreshJob();
            }}
          >
            刷新任务与结果
          </Button>
          <Button
            type="button"
            variant="outline"
            disabled={
              state.cancelling ||
              !allowed("cancel_analysis_job") ||
              (jobState !== "queued" && jobState !== "running")
            }
            onClick={() => {
              void controller.cancel();
            }}
          >
            取消此任务
          </Button>
        </>
      )}
      <p role="status">{state.error}</p>
      {result && (
        <div role="region" aria-label="试验性摘要结果" tabIndex={0}>
          <p>
            {result.freshness === "stale"
              ? "结果已过期，请重新核对来源。"
              : "结果对应已记录的来源版本。"}{" "}
            ·{" "}
            {result.evidence?.coverage.selected_text_complete
              ? "已包含所选缓存文本"
              : "所选文本未完整包含"}{" "}
            · 远程完整性未知
          </p>
          {result.evidence && (
            <p>
              证据包 {result.evidence.packet_id} · 来源版本 {result.evidence.source_version} ·{" "}
              {result.evidence.coverage.selected_chars} 字符 · 遗漏{" "}
              {result.evidence.omissions.length} 项
            </p>
          )}
          {result.output?.claims.length === 0 && <p>未找到能够支持回答的证据。</p>}
          {result.output?.claims.map((claim) => (
            <div key={`${claim.text}:${claim.citations.join(",")}`}>
              <p>{claim.text}</p>
              {claim.citations.map((id) => {
                const passage = result.evidence?.passages.find((p) => p.id === id);
                const sourceVersion = result.evidence?.source_version;
                return (
                  <Button
                    type="button"
                    variant="outline"
                    key={id}
                    disabled={!passage || sourceVersion == null || !allowed("read_document")}
                    onClick={() => {
                      if (passage && sourceVersion != null) openSource(passage, sourceVersion);
                    }}
                  >
                    来源 {passage?.kind === "attachment_text" ? "附件" : "正文"}
                    {passage?.locator.page_number ? ` · 第 ${passage.locator.page_number} 页` : ""}
                    {passage?.locator.section_label ? ` · ${passage.locator.section_label}` : ""} ·{" "}
                    {id}
                  </Button>
                );
              })}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}
