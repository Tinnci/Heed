import { useEffect, useRef, useState } from "react";
import { Button } from "./components/ui/button";
import { Disclosure } from "./components/ui/collapsible";
import type { ConversationDetail, DesktopClient } from "./generated/core-api";

type ConversationPanelProps = {
  entry: string;
  sourceVersion?: number;
  client: DesktopClient;
  allowed: (method: string) => boolean;
  openMember?: (entry: string) => void;
};

// Header grouping is an explicit local read, separate from body/model analysis.
export function ConversationPanel(props: ConversationPanelProps) {
  const enabled = props.allowed("get_conversation");
  if (!enabled) return null;
  const scope = JSON.stringify([props.entry, props.sourceVersion, enabled]);
  return <ConversationPanelBody key={scope} {...props} />;
}

function ConversationPanelBody({ entry, client, allowed, openMember }: ConversationPanelProps) {
  const [page, setPage] = useState<ConversationDetail | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [stale, setStale] = useState(false);
  const generation = useRef(0);
  useEffect(() => {
    const gen = generation;
    return () => {
      ++gen.current;
    };
  }, []);
  async function load(more = false) {
    if (
      busy ||
      !allowed("get_conversation") ||
      (more && (!page?.next_cursor || stale || page.items.length >= 500))
    )
      return;
    const current = ++generation.current;
    const previous = more && page?.next_cursor ? page : null;
    const cursor = previous?.next_cursor;
    setBusy(true);
    setError("");
    if (!more) {
      setPage(null);
      setStale(false);
    }
    try {
      const next = await client("get_conversation", {
        entry_id: entry,
        limit: 25,
        ...(previous && cursor ? { cursor, if_version: previous.version } : {}),
      });
      if (current !== generation.current) return;
      if (
        previous &&
        (previous.version !== next.version ||
          previous.conversation_id !== next.conversation_id ||
          previous.profile_id !== next.profile_id)
      ) {
        throw new Error("会话来源已变化，请重新读取会话。");
      }
      const items = previous
        ? [
            ...new Map(
              [...previous.items, ...next.items].map((item) => [item.entry_id, item]),
            ).values(),
          ]
        : next.items;
      setPage({ ...next, items });
      setBusy(false);
    } catch (cause) {
      if (current !== generation.current) return;
      setBusy(false);
      setStale(Boolean(previous));
      setError(
        `${cause instanceof Error ? cause.message : String(cause)}${previous ? " 请重新读取会话后继续。" : ""}`,
      );
    }
  }
  return (
    <section className="reader-section-card" aria-label="本地邮件会话">
      <div className="reader-section-header">
        <h3>本地会话</h3>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={busy}
          onClick={() => {
            void load();
          }}
        >
          {busy ? "正在读取会话…" : page ? "重新读取会话" : "查看本地会话"}
        </Button>
      </div>
      <p className="reader-section-note">
        根据已缓存邮件头中的 Message-ID
        与回复引用关联邮件；不按相同主题合并。远程邮件可能未包含。此处显示会话成员，不生成会话摘要。
      </p>
      <p className="reader-section-status" role="status">
        {error}
      </p>
      {page && (
        <>
          <p>
            已显示 {page.items.length} / {page.member_count} 封本地邮件
          </p>
          <p>
            缓存邮件头 {page.coverage.cached_headers} · 缺失 {page.coverage.missing_headers} · 截断{" "}
            {page.coverage.truncated_headers} · 无效 {page.coverage.invalid_headers} · 引用限制{" "}
            {page.coverage.reference_limits} · 歧义引用 {page.coverage.ambiguous_reference_ids} ·
            远程完整性未知
          </p>
          <ul>
            {page.items.map((member) => {
              const date = new Date(member.internal_date * 1000);
              const dateText = Number.isFinite(date.getTime())
                ? date.toLocaleString("zh-CN", { dateStyle: "medium", timeStyle: "short" })
                : "时间未知";
              return (
                <li key={member.entry_id}>
                  <p>
                    {member.subject || "无主题"} · {member.sender || "未知发件人"}
                  </p>
                  <p>
                    {dateText} · {member.mailbox}
                    {member.entry_id === entry ? " · 当前邮件" : ""} ·{" "}
                    {member.source_id ? "有缓存来源" : "没有缓存来源"}
                  </p>
                  <Disclosure label="来源诊断" variant="ghost" size="xs">
                    <p>
                      本地邮件 {member.entry_id} · 邮件头 {member.header_state} · 缓存来源版本{" "}
                      {member.source_version ?? "无"}
                    </p>
                  </Disclosure>
                  {openMember && (
                    <Button
                      type="button"
                      variant="outline"
                      disabled={busy || stale || member.entry_id === entry}
                      onClick={() => {
                        openMember(member.entry_id);
                      }}
                    >
                      打开此邮件
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
          <Disclosure label="会话诊断" variant="ghost" size="xs">
            <p>
              账户 {page.account_id} · 资料库 {page.profile_id} · 会话 {page.conversation_id} · 版本{" "}
              {page.version}
            </p>
          </Disclosure>
          {page.next_cursor &&
            (page.items.length < 500 ? (
              <Button
                type="button"
                variant="outline"
                disabled={busy || stale}
                onClick={() => {
                  void load(true);
                }}
              >
                加载更多会话邮件
              </Button>
            ) : (
              <p>已达到此视图 500 封邮件上限；会话还有其他成员。</p>
            ))}
        </>
      )}
    </section>
  );
}
