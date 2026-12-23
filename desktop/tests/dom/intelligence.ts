import { mountMailReader } from "../../src/mail-reader";
import { mountIntelligencePanel } from "../../src/intelligence-panel";
import "../../src/style.css";
const calls: { method: string; params: any }[] = [];
let mode = "running";
const panel = mountIntelligencePanel(document.querySelector("#root")!, (async (
  method: string,
  params: any,
) => {
  calls.push({ method, params });
  if (method === "get_background_indexing" || method === "set_background_indexing") {
    if (params.mode) mode = params.mode;
    return {
      mode,
      automatic_processing: false,
      pause_behavior: "finish_current",
      explicit_runs_allowed: true,
    };
  }
  if (method === "get_analysis_status")
    return {
      configured_model: { model_id: "test-local" },
      permission_boundary: "linux_bubblewrap_required",
      automatic_processing: false,
    };
  if (method === "run_analysis_jobs")
    return { processed: true, job_id: "queued-profile-task", state: "succeeded" };
  if (method === "get_semantic_status")
    return { available_in_binary: true, model_id: "test-local" };
  if (method === "search_content")
    return {
      items: [
        {
          entry_id: "entry",
          document_id: "doc",
          chunk_id: "chunk",
          source_version: 7,
          subject: "合约附件",
          sender: "alice",
          account_id: "local",
          mailbox: "INBOX",
          kind: "attachment_text",
          locator: { start: 20, page_number: 2 },
          match: { text: "合约续期截止时间" },
        },
      ],
      page: { next_cursor: null },
      meta: {
        coverage: {
          parsed_sources: 1,
          raw_sources: 2,
          unsupported_parts: 1,
          truncated_documents: 1,
        },
      },
    };
  if (method === "read_document")
    return {
      entry_id: "entry",
      id: "doc",
      source_version: 7,
      offset: 20,
      end_offset: 35,
      locator: { page_number: 2 },
      text: "原始附件证据",
      next_offset: null,
    };
  throw new Error(method);
}) as any);
panel.capabilities([
  "get_background_indexing",
  "set_background_indexing",
  "get_semantic_status",
  "search_content",
  "read_document",
  "get_analysis_status",
  "run_analysis_jobs",
]);
document.querySelector<HTMLButtonElement>("#open")!.onclick = () => panel.open();
(window as any).runDomChecks = async () => {
  const assert = (ok: unknown, why: string) => {
    if (!ok) throw new Error(why);
  };
  const until = async (check: () => unknown) => {
    for (let n = 0; n < 200; n++) {
      if (check()) return;
      await new Promise((r) => setTimeout(r, 10));
    }
    throw new Error("timeout");
  };
  const button = (text: string) =>
    [...document.querySelectorAll<HTMLButtonElement>("dialog button")].find((b) =>
      b.textContent?.includes(text),
    )!;
  try {
    document.querySelector<HTMLButtonElement>("#open")!.click();
    await until(() => button("暂停后台处理") && !button("暂停后台处理").disabled);
    button("暂停后台处理").click();
    await until(() => button("恢复后台处理"));
    const input = document.querySelector<HTMLInputElement>('input[type="search"]')!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setter.call(input, "续期");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const select = document.querySelector<HTMLSelectElement>("dialog select")!;
    select.value = "hybrid";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    document.querySelector<HTMLFormElement>("dialog form")!.requestSubmit();
    await until(() => button("合约附件"));
    button("合约附件").click();
    await until(() => document.querySelector("dialog pre")?.textContent === "原始附件证据");
    assert(
      calls.some(
        (c) =>
          c.method === "search_content" && c.params.mode === "hybrid" && c.params.query === "续期",
      ),
      "hybrid form request",
    );
    assert(
      calls.some(
        (c) =>
          c.method === "read_document" &&
          c.params.if_source_version === 7 &&
          c.params.offset === 20,
      ),
      "source version and location",
    );
    assert(
      document.querySelector("dialog")?.textContent?.includes("远程完整性未知"),
      "truthful coverage",
    );
    assert(
      !calls.some((c) => ["fetch_body", "set_seen", "request_sync"].includes(c.method)),
      "no mail mutation or remote fetch",
    );
    assert(!calls.some((c) => c.method === "run_analysis_jobs"), "queue processing is explicit");
    button("处理一个排队摘要任务").click();
    await until(() =>
      document.querySelector("dialog")?.textContent?.includes("queued-profile-task"),
    );
    button("关闭").click();
    await until(() => !document.querySelector("dialog")!.open);
    panel.dispose();
    const readerHost = document.createElement("section");
    document.body.append(readerHost);
    const readerCalls: { method: string; params: any }[] = [];
    const readerState = {
      message: {
        id: "mail",
        subject: "证据测试",
        sender: "local",
        internal_date: 1,
        flags: [],
        body_cached: true,
      },
      body: "缓存正文",
      emptyTitle: "",
      emptyText: "",
      seenLabel: "已读",
      seenDisabled: true,
      operation: "",
    };
    const readerClient = (async (method: string, params: any) => {
      readerCalls.push({ method, params });
      if (method === "get_analysis_status")
        return {
          configured_model: { model_id: "test-local" },
          permission_boundary: "linux_bubblewrap_required",
          automatic_processing: false,
        };
      if (method === "analyze_message")
        return { job_id: "summary-job", request_id: params.request_id, state: "queued" };
      if (method === "get_analysis_job")
        return { job_id: "summary-job", state: "succeeded", freshness: "current" };
      if (method === "read_analysis_result")
        return {
          job_id: "summary-job",
          freshness: "current",
          evidence: {
            packet_id: "summary-packet",
            source_version: 11,
            coverage: { selected_text_complete: false, selected_chars: 20 },
            omissions: [{ reason: "passage_or_text_budget" }],
            passages: [
              { id: "citation1", document_id: "d", kind: "body", locator: { start: 5, end: 9 } },
            ],
          },
          output: { claims: [{ text: "试验性摘要结论", citations: ["citation1"] }] },
        };
      if (method === "get_content_manifest")
        return {
          source_version: 11,
          attachments: [{ id: "a", filename: "合同", extraction: "unsupported" }],
          documents: [],
          coverage: { state: "partial", freshness: "current" },
        };
      if (method === "get_message_evidence")
        return {
          packet_id: "packet-test",
          profile_id: "profile-test",
          source_id: "raw",
          source_version: 11,
          parser_version: 2,
          passages: [
            {
              id: "p",
              document_id: "d",
              kind: "body",
              text: "正文证据",
              locator: { start: 5, end: 9 },
            },
          ],
          omissions: [
            { reason: "unavailable_text", extraction: "unsupported", omitted_chars: null },
          ],
          coverage: { selected_text_complete: false, extraction: { state: "partial" } },
        };
      if (method === "read_document")
        return {
          source_version: 11,
          offset: 5,
          end_offset: 9,
          locator: {},
          text: "正文证据",
          next_offset: null,
        };
      throw new Error(method);
    }) as any;
    let evidenceAllowed = false;
    const reader = mountMailReader(
      readerHost,
      () => {},
      readerState,
      () => {},
      readerClient,
      (method) => method !== "get_message_evidence" || evidenceAllowed,
    );
    const rb = (text: string) =>
      [...readerHost.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
        b.textContent?.includes(text),
      )!;
    await until(() => rb("查看本地附件文本"));
    rb("查看本地附件文本").click();
    await until(
      () =>
        readerHost.textContent?.includes("未命名附件") || readerHost.textContent?.includes("合同"),
    );
    assert(!rb("预览正文"), "missing evidence capability hides action");
    evidenceAllowed = true;
    reader.update({ ...readerState });
    await until(() => rb("预览正文"));
    rb("预览正文").click();
    await until(() => readerHost.textContent?.includes("packet-test"));
    assert(
      readerCalls.find((c) => c.method === "get_message_evidence")?.params.attachment_ids.length ===
        0,
      "attachments never implicit",
    );
    const checkbox = readerHost.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    checkbox.click();
    assert(!readerHost.textContent?.includes("packet-test"), "scope change invalidates preview");
    rb("预览正文").click();
    await until(() => readerHost.textContent?.includes("packet-test"));
    assert(
      readerCalls.filter((c) => c.method === "get_message_evidence").at(-1)?.params
        .attachment_ids[0] === "a",
      "explicit attachment selection",
    );
    assert(
      readerHost.textContent?.includes("所选文本未完整包含") &&
        readerHost.textContent?.includes("unavailable_text"),
      "partial packet and unknown text visible",
    );
    rb("字符 5–9").click();
    await until(() => readerCalls.some((c) => c.method === "read_document"));
    assert(
      readerCalls.find((c) => c.method === "read_document")?.params.if_source_version === 11,
      "passage source fence",
    );
    assert(
      !readerCalls.some((c) => c.method === "analyze_message"),
      "no summary requested by source reading",
    );
    rb("检查摘要功能").click();
    await until(() => !rb("请求有限文本摘要").disabled);
    rb("请求有限文本摘要").click();
    await until(() => readerHost.textContent?.includes("summary-job"));
    assert(
      readerCalls.find((c) => c.method === "analyze_message")?.params.attachment_ids[0] === "a",
      "summary explicit attachment scope",
    );
    assert(
      !readerCalls.some((c) => c.method === "run_analysis_jobs"),
      "reader request only queues",
    );
    rb("刷新任务与结果").click();
    await until(() => readerHost.textContent?.includes("试验性摘要结论"));
    assert(readerHost.textContent?.includes("所选文本未完整包含"), "summary partial coverage");
    const beforeReads = readerCalls.filter((c) => c.method === "read_document").length;
    rb("citation1").click();
    await until(() => readerCalls.filter((c) => c.method === "read_document").length > beforeReads);
    assert(
      readerCalls.filter((c) => c.method === "read_document").at(-1)?.params.if_source_version ===
        11,
      "summary citation version",
    );
    reader.dispose();
    readerHost.remove();
    return { passed: true, mode: "intelligence", checks: 19, realRpc: false };
  } catch (error) {
    return { passed: false, error: String(error) };
  }
};
