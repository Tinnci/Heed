import { useEffect, useId, useRef, useState } from "react";
import { Button } from "./components/ui/button";
import { Checkbox } from "./components/ui/checkbox";
import { Input } from "./components/ui/input";
import { Textarea } from "./components/ui/textarea";
import { formatCoreError } from "./core-errors.ts";
import type { CoreClient, LocalSubmission } from "./generated/core-api";
import {
  buildReplyAllRecipients,
  describeSentCopyStatus,
  describeSubmissionStatus,
  extractEmailAddress,
  forwardSubject,
  parseRecipients,
  quoteReplyBody,
  replySubject,
} from "./reply-draft";

type ReplyDraftMode = "reply" | "reply_all" | "forward";

type ReplyDraftPanelProps = {
  entry: string;
  accountId: string;
  sender: string;
  subject: string;
  to?: string;
  cc?: string;
  originalBody?: string;
  client: CoreClient;
  allowed: (method: string) => boolean;
};

export function ReplyDraftPanel(props: ReplyDraftPanelProps) {
  if (!props.allowed("prepare_submission")) return null;
  return <ReplyDraftPanelBody key={props.entry} {...props} />;
}

function ReplyDraftPanelBody({
  accountId,
  sender,
  subject,
  to: originalTo = "",
  cc = "",
  originalBody = "",
  client,
  allowed,
}: ReplyDraftPanelProps) {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<ReplyDraftMode>("reply");
  const [from, setFrom] = useState(() => (accountId.includes("@") ? accountId : ""));
  const [to, setTo] = useState(() => extractEmailAddress(sender));
  const [draftSubject, setDraftSubject] = useState(() => replySubject(subject));
  const [body, setBody] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [submission, setSubmission] = useState<LocalSubmission | null>(null);
  const [hasIntent, setHasIntent] = useState(false);
  const idPrefix = useId();
  const fromId = `${idPrefix}-from`;
  const toId = `${idPrefix}-to`;
  const subjectId = `${idPrefix}-subject`;
  const bodyId = `${idPrefix}-body`;
  const confirmId = `${idPrefix}-confirm`;
  const commandId = useRef<string | null>(null);
  const generation = useRef(0);
  useEffect(() => {
    const gen = generation;
    return () => {
      ++gen.current;
    };
  }, []);

  async function saveDraft() {
    if (busy || submission || !confirmed) return;
    const fromAddr = from.trim();
    const recipients = parseRecipients(to);
    if (!accountId) {
      setError("缺少当前账号标识，无法保存待发送草稿。");
      return;
    }
    if (!fromAddr) {
      setError("请填写发件地址。");
      return;
    }
    if (recipients.length === 0 || recipients.length > 100) {
      setError("请填写 1 至 100 个收件地址（逗号或分号分隔）。");
      return;
    }
    const id = (commandId.current ??= crypto.randomUUID());
    setHasIntent(true);
    const current = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const saved = await client("prepare_submission", {
        command_id: id,
        account_id: accountId,
        from: fromAddr,
        to: recipients,
        subject: draftSubject.trim(),
        body,
      });
      if (current === generation.current) {
        setSubmission(saved);
        setBusy(false);
      }
    } catch (cause) {
      if (current === generation.current) {
        setBusy(false);
        setError(
          `${formatCoreError(cause)} · 未修改重试会保留同一 command_id；修改内容后会使用新 ID。`,
        );
      }
    }
  }

  async function checkReceipt() {
    const id = submission?.command_id ?? commandId.current;
    if (busy || !id || !allowed("get_submission")) return;
    const current = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const found = await client("get_submission", { command_id: id });
      if (current === generation.current) {
        setSubmission(found);
        setBusy(false);
        if (!found) setError("未查到对应草稿回执，请确认是否已保存。");
      }
    } catch (cause) {
      if (current === generation.current) {
        setBusy(false);
        setError(formatCoreError(cause));
      }
    }
  }

  async function runSubmissionAction(
    label: string,
    work: (id: string) => Promise<LocalSubmission | null>,
  ) {
    const id = submission?.command_id;
    if (busy || !id) return;
    const current = ++generation.current;
    setBusy(true);
    setError("");
    try {
      const updated = await work(id);
      if (current !== generation.current) return;
      if (updated) {
        setSubmission(updated);
      } else if (allowed("get_submission")) {
        const refreshed = await client("get_submission", { command_id: id });
        if (current === generation.current) setSubmission(refreshed);
      }
      if (current === generation.current) setBusy(false);
    } catch (cause) {
      if (current === generation.current) {
        setBusy(false);
        setError(`${label}失败：${formatCoreError(cause)}`);
      }
    }
  }

  function resetIntentOnEdit() {
    if (!submission && commandId.current !== null) {
      commandId.current = null;
      setHasIntent(false);
    }
  }

  function startNewDraft() {
    commandId.current = null;
    setHasIntent(false);
    setConfirmed(false);
    setSubmission(null);
    setBody("");
    setError("");
  }

  const smtpInfo = submission ? describeSubmissionStatus(submission.status) : null;
  const sentInfo = submission ? describeSentCopyStatus(submission.sent_copy_status) : null;

  function switchMode(next: ReplyDraftMode) {
    if (busy || submission) return;
    resetIntentOnEdit();
    setMode(next);
    if (next === "reply") {
      setTo(extractEmailAddress(sender));
      setDraftSubject(replySubject(subject));
    } else if (next === "reply_all") {
      const recipients = buildReplyAllRecipients(
        sender,
        originalTo ? [originalTo] : [],
        cc ? [cc] : [],
        accountId,
      );
      setTo([...recipients.to, ...recipients.cc].join(", "));
      setDraftSubject(replySubject(subject));
    } else {
      setTo("");
      setDraftSubject(forwardSubject(subject));
    }
    if (!body.trim() && originalBody.trim()) {
      const label =
        next === "forward"
          ? "---------- Forwarded message ----------"
          : `On original, ${sender} wrote:`;
      setBody(quoteReplyBody(originalBody, label));
    }
  }

  return (
    <section className="reader-draft-panel" aria-label="回复草稿">
      <div className="reader-draft-header">
        <h3>回复草稿</h3>
        <Button
          id="reply-draft-toggle"
          type="button"
          variant="outline"
          size="sm"
          aria-expanded={open}
          onClick={() => setOpen((value) => !value)}
        >
          {open ? "收起草稿" : "起草回复"}
        </Button>
      </div>
      {open && (
        <form
          className="reader-draft-form"
          onSubmit={(event) => {
            event.preventDefault();
            void saveDraft();
          }}
        >
          <div className="reader-draft-modes" role="group" aria-label="草稿模式">
            {(
              [
                ["reply", "回复"],
                ["reply_all", "回复全部"],
                ["forward", "转发"],
              ] as const
            ).map(([key, label]) => (
              <Button
                key={key}
                type="button"
                variant={mode === key ? "default" : "outline"}
                size="sm"
                aria-pressed={mode === key}
                disabled={busy || Boolean(submission)}
                onClick={() => switchMode(key)}
              >
                {label}
              </Button>
            ))}
          </div>
          <p className="reader-draft-note">
            仅在本地冻结为待发送草稿（固定 Message-ID 与 MIME 摘要），不会自动通过 SMTP 发送。
          </p>
          <label htmlFor={fromId}>
            发件地址
            <Input
              id={fromId}
              type="email"
              value={from}
              disabled={busy || Boolean(submission)}
              placeholder="you@example.com"
              onChange={(event) => {
                resetIntentOnEdit();
                setFrom(event.currentTarget.value);
              }}
            />
          </label>
          <label htmlFor={toId}>
            收件地址
            <Input
              id={toId}
              type="text"
              value={to}
              disabled={busy || Boolean(submission)}
              placeholder="recipient@example.com"
              onChange={(event) => {
                resetIntentOnEdit();
                setTo(event.currentTarget.value);
              }}
            />
          </label>
          <label htmlFor={subjectId}>
            主题
            <Input
              id={subjectId}
              type="text"
              value={draftSubject}
              disabled={busy || Boolean(submission)}
              onChange={(event) => {
                resetIntentOnEdit();
                setDraftSubject(event.currentTarget.value);
              }}
            />
          </label>
          <label htmlFor={bodyId}>
            正文
            <Textarea
              id={bodyId}
              rows={5}
              value={body}
              disabled={busy || Boolean(submission)}
              placeholder="输入纯文本回复内容…"
              onChange={(event) => {
                resetIntentOnEdit();
                setBody(event.currentTarget.value);
              }}
            />
          </label>
          {!submission && (
            <label className="reader-evidence-option" htmlFor={confirmId}>
              <Checkbox
                id={confirmId}
                checked={confirmed}
                disabled={busy}
                onCheckedChange={(checked) => setConfirmed(checked === true)}
              />
              <span>我已核对收件人、主题与正文，同意冻结此待发送草稿。</span>
            </label>
          )}
          <div className="reader-draft-actions">
            <Button type="submit" disabled={busy || Boolean(submission) || !confirmed}>
              {busy ? "正在保存…" : hasIntent && !submission ? "重试保存草稿" : "保存待发送草稿"}
            </Button>
            {(hasIntent || submission) && allowed("get_submission") && (
              <Button
                type="button"
                variant="outline"
                disabled={busy}
                onClick={() => {
                  void checkReceipt();
                }}
              >
                查询回执
              </Button>
            )}
            {submission?.status === "prepared" && allowed("flush_smtp") && (
              <Button
                type="button"
                disabled={busy}
                onClick={() => {
                  void runSubmissionAction("发送", (id) =>
                    client("flush_smtp", { command_id: id, confirm_send: true }),
                  );
                }}
              >
                {busy ? "正在发送…" : "确认发送"}
              </Button>
            )}
            {submission?.status === "accepted" &&
              submission.sent_copy_status === "not_started" &&
              allowed("flush_sent_copy") && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={() => {
                    void runSubmissionAction("同步已发送副本", (id) =>
                      client("flush_sent_copy", { command_id: id }),
                    );
                  }}
                >
                  同步已发送副本
                </Button>
              )}
            {submission?.status === "accepted" &&
              submission.sent_copy_status !== "saved" &&
              allowed("reconcile_sent_copy") && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={() => {
                    void runSubmissionAction("核对已发送", (id) =>
                      client("reconcile_sent_copy", { command_id: id }),
                    );
                  }}
                >
                  核对已发送
                </Button>
              )}
            {submission && (
              <Button type="button" variant="ghost" disabled={busy} onClick={startNewDraft}>
                新建草稿
              </Button>
            )}
          </div>
          {error && (
            <p className="reader-draft-status" role="status">
              {error}
            </p>
          )}
          {submission && smtpInfo && sentInfo && (
            <dl className="reader-draft-receipt" aria-label="草稿回执">
              <dt>SMTP 状态</dt>
              <dd>
                {smtpInfo.label}
                {submission.response_code ? ` · ${submission.response_code}` : ""}
              </dd>
              <dt>处理说明</dt>
              <dd>{smtpInfo.guidance}</dd>
              <dt>Sent 副本</dt>
              <dd>{sentInfo.label}</dd>
              <dt>副本说明</dt>
              <dd>{sentInfo.guidance}</dd>
              <dt>Command ID</dt>
              <dd>{submission.command_id}</dd>
              <dt>Message-ID</dt>
              <dd>{submission.message_id}</dd>
              <dt>MIME SHA-256</dt>
              <dd>{submission.mime_sha256.slice(0, 16)}…</dd>
            </dl>
          )}
        </form>
      )}
    </section>
  );
}
