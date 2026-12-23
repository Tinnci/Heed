import { useEffect, useRef, useState } from "react";
import { Button } from "./components/ui/button";
import type { DesktopClient, MessageInsights } from "./generated/core-api";

type InsightsPanelProps = {
  entry: string;
  version: number | undefined;
  attachments: readonly string[];
  client: DesktopClient;
  allowed: (method: string) => boolean;
  openSource: (document: string, offset: number, version: number) => void;
};

export function InsightsPanel(props: InsightsPanelProps) {
  if (!props.allowed("get_message_insights")) return null;
  const scope = JSON.stringify([
    props.entry,
    props.version,
    [...props.attachments].sort((a, b) => a.localeCompare(b)),
  ]);
  return <InsightsPanelBody key={scope} {...props} />;
}

function InsightsPanelBody({
  entry,
  version,
  attachments,
  client,
  allowed,
  openSource,
}: InsightsPanelProps) {
  const [result, setResult] = useState<MessageInsights | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const generation = useRef(0);
  useEffect(() => {
    const gen = generation;
    return () => {
      ++gen.current;
    };
  }, []);
  async function extract() {
    const current = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const next = await client("get_message_insights", {
        entry_id: entry,
        include_body: true,
        attachment_ids: [...attachments],
        if_source_version: version,
        max_chars: 24000,
        max_passages: 16,
      });
      if (current === generation.current) {
        setResult(next);
        setBusy(false);
      }
    } catch (cause) {
      if (current === generation.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
        setBusy(false);
      }
    }
  }
  const labels = {
    date: "日期与星期",
    amount: "金额",
    email: "邮箱",
    url: "链接",
    action_candidate: "行动候选",
  };
  return (
    <section aria-label="邮件要点提取">
      <h3>日期、金额与行动线索</h3>
      <p>从正文与勾选附件提取原文线索，无需模型。星期不推断具体日期，行动候选不会自动创建任务。</p>
      <Button
        type="button"
        variant="outline"
        disabled={busy || version === undefined}
        onClick={() => {
          void extract();
        }}
      >
        {busy ? "正在提取…" : "提取邮件要点"}
      </Button>
      <p role="status">{error}</p>
      {result && (
        <>
          <p>
            {result.coverage.selected_text_complete ? "已读取所选缓存文本" : "部分文本未包含"}
            {result.items_truncated ? " · 要点达到显示上限" : ""} · {result.items.length} 项
          </p>
          {!result.items.length && <p>未找到日期、金额、联系人、链接或行动线索。</p>}
          {Object.entries(labels).map(([kind, label]) => {
            const items = result.items.filter((item) => item.kind === kind);
            return (
              items.length > 0 && (
                <div key={kind}>
                  <h4>{label}</h4>
                  <ul>
                    {items.map((item) => (
                      <li key={item.id}>
                        <span>{item.text}</span>
                        {item.normalized && item.normalized !== item.text && (
                          <span> · {item.normalized}</span>
                        )}
                        {item.attribution !== "unclassified" && (
                          <span>
                            {" "}
                            · {item.attribution === "quoted" ? "引用文本" : "可能为签名"}
                          </span>
                        )}
                        <Button
                          type="button"
                          variant="outline"
                          disabled={result.source_version == null || !allowed("read_document")}
                          onClick={() => {
                            if (result.source_version != null)
                              openSource(
                                item.locator.document_id,
                                item.locator.start,
                                result.source_version,
                              );
                          }}
                        >
                          查看原文
                          {item.locator.page_number ? ` · 第 ${item.locator.page_number} 页` : ""}
                          {item.locator.section_label ? ` · ${item.locator.section_label}` : ""}
                        </Button>
                      </li>
                    ))}
                  </ul>
                </div>
              )
            );
          })}
        </>
      )}
    </section>
  );
}
