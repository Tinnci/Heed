# Agent 读取与本地检索 MVP

沿用 Rust core、SQLite FTS5 与 Python 标准库 CLI；Deno 不是要求。普通读取不需要模型，
可选 feature 接入离线 embedding，模型安装是显式独立操作，不使用远端 Embedding 服务。
core 自动迁移到 schema 19（在 schema 18 可空 `in_reply_to`/`references_json` 列基础上增加 `entries_fts_trigram` 支持 CJK/子串索引）。CLI 通过与桌面端相同的 framed JSON-RPC
调用 core；旧 `list`、`search` 保持成功输出，旧 `read` 改为有界正文并补充 `body_page` 和信任标记。

## 运行

需要 Rust 工具链和 Python 3.14+。先构建 core，再选一个没有被桌面端或其他 core
占用的 profile。新读取命令要求数据库已经存在，避免路径拼错时创建空邮箱。

```sh
cargo build -p heed-core
python3 scripts/heed-cli.py commands
python3 scripts/heed-cli.py schema mail.search

# 可选：导入仓库中的合成邮箱，体验离线流程；不要对真实 profile 执行此导入。
target/debug/heed-core sync-fixture .cache/agent-demo.db core/tests/fixtures/package-mailbox.json
python3 scripts/heed-cli.py --db .cache/agent-demo.db message list --limit 5
python3 scripts/heed-cli.py --db .cache/agent-demo.db index status
```

对真实邮箱，继续使用已有的显式同步和按需抓取入口：

```sh
# 密码由现有 HEED_IMAP_PASSWORD 环境变量交给 core，配置文件不包含密码。
python3 scripts/heed-cli.py --db /absolute/path/mail.db --config /absolute/path/imap.json sync
python3 scripts/heed-cli.py --db /absolute/path/mail.db --config /absolute/path/imap.json read MESSAGE_ID --fetch
```

`MESSAGE_ID` 是列表或搜索返回的本地 `id`，不是 IMAP UID 或 RFC Message-ID。
CLI 的 `--db`、`--core`、`--config`、`--pretty` 位于资源命令前面。

## 推荐 Agent 流程

1. 运行 `commands`，按需读取 `schema mail.search` / `schema message.get`。
   这两个发现命令不需要数据库或 core 二进制。
2. 先查 `index status`，判断哪些内容尚未缓存。
3. 用 `mail search` 或 `message list` 获取少量候选，只展开相关邮件。
4. `message get ID` 默认返回 overview，正文最多 240 个 Unicode 字符。
   用 text view 和 `next_offset` 继续读取，保留邮件 ID 与 locator 作为证据。
5. 正文缺失时，根据任务需要显式调用已有 `read ID --fetch`，再检索。
   新读取入口即使带全局 `--config` 也不联网、不触发同步。

```sh
python3 scripts/heed-cli.py --db /absolute/path/mail.db mail search \
  --query 'acceptance deadline' --account-id work --sender client@example.com \
  --limit 10 --fields subject,sender,internal_date

python3 scripts/heed-cli.py --db /absolute/path/mail.db mail search \
  --query '验收' --mode substring --limit 10

python3 scripts/heed-cli.py --db /absolute/path/mail.db message list \
  --account-id work --mailbox INBOX --unread --limit 20

python3 scripts/heed-cli.py --db /absolute/path/mail.db message get MESSAGE_ID --view metadata
python3 scripts/heed-cli.py --db /absolute/path/mail.db message get MESSAGE_ID \
  --view text --offset 0 --max-chars 4000
```

## 契约与检索语义

规范契约由 [shared/core-protocol.json](../shared/core-protocol.json) 拥有；[shared/agent-read.json](../shared/agent-read.json) 是生成的 Agent 投影。CLI 根据其中的
inputSchema 创建参数，core 独立校验输入。新 RPC 为 `search_local`、`read_message`、
`get_index_status`，由 `hello.capabilities` 发现；`agent_read_version` 为 `1.5`。
内容阶段另增加 `message content`、`document search/get`、`attachment get`、`index jobs/build/retry`；
命令、来源版本、派生任务和资源边界见 [内容流水线](CONTENT_PIPELINE.md)。

| 能力 | 行为 |
| --- | --- |
| lexical | 空白分隔的字面查询项取 AND；FTS 标点被引用，不能注入 FTS 操作符。按 BM25 排序，subject/sender/body 权重 5/2/1，时间与 ID 打破平局。 |
| substring | 对主题、发件人、已缓存正文进行子串匹配，支持短中文或编号；按时间倒序。SQLite `lower()` 只提供 ASCII 大小写折叠。此模式扫描本地内容，较大邮箱需控制使用。 |
| 无查询的列表 | 按时间与本地 ID 倒序；可以用与搜索相同的过滤器。 |
| 时间范围 | `--since` 含边界，`--before` 不含边界，使用 IMAP INTERNALDATE 的 Unix 秒；不解析 Gmail 查询语法。 |
| 未读 | 包含尚未确认的本地 Seen 意图，与已有读取显示保持一致。 |
| 分页 | 默认 20，范围 1–100；`page.next_cursor` 绑定持久 profile identity、查询、过滤器、模式和独立 search revision，可改变下一页大小。搜索相关数据变化后报 `CURSOR_STALE`，重新搜索；展示事件和同步心跳不会使其失效。当前使用有版本检查的 OFFSET 分页。 |
| 正文分段 | `--max-chars` 默认 4000，最大 32000；偏移单位是 Unicode codepoint，包含 start、不包含 end。locator 指向缓存的规范化正文，不是原 MIME 字节偏移。 |
| 字段投影 | `--fields` 缩减结果字段，保留本地 ID、账户、邮箱、RFC ID；搜索还保留 match/source/relevance。信任标记、覆盖状态和游标始终保留。 |
| 精简文本 | `message get ID --view text --format text` 只输出指定正文片段；需要截断、来源和定位信息时使用默认 JSON。 |

原有读取/搜索结果包含 `schema_version: "1.0"`。正文与搜索内容标记 `source_trust: "untrusted"`。
搜索的 `match.field/text` 给出匹配字段与有界摘录，`[[...]]` 是词法匹配标记；
摘录最多 480 字符。`source.message_id` 可以直接用于 `message get`。
`relevance.score` 为取反的 BM25（越大越相关），它不是概率，也不是邮件优先级。
不同账户/过滤范围的排序仍使用同一 FTS 表的全局语料统计。

metadata view 不返回正文；overview/text 的 `body.cached=false`、`text=null` 表示尚未缓存，
不能理解为正文为空。已缓存的空正文返回空字符串。`truncated` 与 `next_offset` 表示还有
后续正文。后续分段传 `--if-version BODY_VERSION`；正文变化时报 `CONTENT_CHANGED`，从零重新读取。
旧 `read` 也支持 `--offset`、`--max-chars`、`--if-version`，默认只返回前 4000 字符。
core、CLI 和桌面宿主共用 4 MiB 响应上限，极长主题等仍可能触发 `RESPONSE_TOO_LARGE`。

coverage 的分母是已同步且 active 的本地邮件：报告 metadata、cached body、raw MIME
覆盖数、扫描是否进行中、历史游标和最近同步状态。`remote_completeness="unknown"`
明确表示不能据此声称远端邮箱已完全检索。`mail search` 的附件索引和语义索引字段仍为 false；附件文本通过 `document search` 检索。
`content` 另报告原文解析、已提取文档、附件、未支持 part 和截断数量，不能把这些数量当作语义索引覆盖率。
按 account/mailbox 缩小 coverage；发件人、时间、未读过滤不改变 coverage 的分母。

stdout 只输出成功数据。错误在 stderr 输出带 `code`、`message`、`retryable`、
`suggested_action` 的 JSON；退出码按语义区分：`0` 成功、`2` `INVALID_ARGUMENT`/`INVALID_CONFIG`、`3` `NOT_FOUND`、`4` `READ_ONLY_MODE`/`ONLINE_REQUIRED`、`5` `PROFILE_IN_USE`/`CORE_BUSY`、`6` `REMOTE_TIMEOUT`/`LOCAL_TASK_TIMEOUT`/`imap_deadline_exceeded`、`1` 其他错误。典型错误包括
`INVALID_ARGUMENT`、`PROFILE_NOT_FOUND`、`PROFILE_IN_USE`、`NOT_FOUND`、
`BODY_NOT_CACHED`、`CURSOR_STALE`、`CONTENT_CHANGED` 和 `RESPONSE_TOO_LARGE`。CLI 错误统一为 JSON。

## 只读模式、默认 Profile、凭据与补齐命令

- **全局只读模式（`HEED_READ_ONLY=1`）：** 保留读取、检索以及只读 IMAP 拉取（`EXAMINE` + `BODY.PEEK`），阻止 `set_seen`/`prepare_submission` RPC 与 `flush-*` / `sweep-blobs --apply` 等写操作并返回 `READ_ONLY_MODE`（退出码 `4`）。
- **默认 Profile：** 未显式传 `--db` / `--config` 时，按 `HEED_DB`、`HEED_CONFIG` 环境变量及 `~/.config/heed/cli.json` 读取默认路径；显式参数优先级最高。
- **无环境变量凭据传递：** CLI 一次性远端命令通过 `--password-stdin` 传入 OS keyring 密码（不再向子进程环境注入 `HEED_IMAP_PASSWORD`）；Unix 长期运行的 `serve`/`serve-shared`/`owner` 支持 `--password-fd <fd>` 匿名管道。`HEED_IMAP_PASSWORD` 仅保留作为非 Unix/开发场景回退。
- **有界补齐与维护：**
  - `backfill-bodies [--limit N] [--max-bytes M] [--max-message-bytes K]`：默认 `limit=20`（1–200）、`max_bytes=20 MiB`、`max_message_bytes=512 KiB`，单会话只读从最新邮件开始补齐正文；超过 `max_message_bytes` 时通过 `BODYSTRUCTURE` 仅拉取文本部分写入 `mailbox_entries.body`（跳过大附件，不写入 `entry_sources`）。
  - `backfill-headers [--limit N]`：单会话只读批量补齐 `IN-REPLY-TO` / `REFERENCES` 线程头（schema 18），供无附件缓存的离线 `conversation get` 使用。
  - `sweep-blobs [--apply]`：默认仅 dry-run 报告孤立外部 Blob；带 `--apply` 时才删除 `<profile>/blobs/<hh>/<sha256>` 中未被 `mime_sources`/`attachment_blobs` 引用的文件，且受 `HEED_READ_ONLY=1` 阻止。
- **邮箱文件夹、渲染、附件导出与运行诊断：**
  - `mailboxes`：列出本地已同步文件夹（`account_id`、`mailbox`、消息数、未读数及同步阶段）；`list` 支持可选 `--account-id` / `--mailbox` 过滤。
  - IMAP 配置支持可选 `"mailboxes": ["INBOX", "Sent"]` 指定多文件夹增量同步范围（省略时仅同步 `mailbox`）。
  - `render-html <entry_id> [--out <path>] [--overwrite]`：调用只读 `get_rendered_message` RPC 生成沙盒化 HTML（阻止外链资源与脚本，内联受限 `cid:` 图片并附带内层 CSP）；指定 `--out` 时以 `0600` 原子写入并仅输出摘要 JSON。
  - `attachment save <entry_id> <attachment_id> --out <path> [--overwrite]`：按 `262144` 字节分块流式调用 `read_attachment` 并校验 SHA-256，以 `0600` 原子写入本地（默认拒绝覆盖已有文件）。
  - `get_runtime_status` 额外报告 `health`（`healthy`/`degraded`/`broken`）、`anomalies` 及 `sandbox_mode`/`sandbox_confined`；`python3 scripts/heed_metrics_diff.py <baseline.json> <current.json> [--pretty] [--fail-on-regression]` 对比两份快照的存储、布局与分位延迟（`p95_upper_us`）变化。

## 范围与验证

读取入口只读取远端事实；`index build/retry` 修改本地纯派生任务和投影。
这些入口不设置 Seen、不记录 opened、不执行正文链接、不加载 HTML
远程资源。打开 profile 仍执行 core 既有的本地中断恢复逻辑并持有独占锁，因此不能和
以默认独占模式运行的桌面进程同时使用同一个 profile。Unix 共享 owner 原型可显式启用：
GUI 和 CLI 同时设置 `HEED_SHARED_CORE=1`，或 CLI 使用 `--shared-core`。
共享模式支持多个读取客户端、`sync`、`backup`、`read --fetch`、`backfill-bodies` RPC 以及 owner 的既有 Seen 调度。Windows 共享传输尚未实现。见 [持续改造进度](CORE_REFACTOR_PROGRESS.md)。
这也不是针对拥有完整 Shell 权限的 Agent 的安全沙箱。
旧 Seen、SMTP 开发命令仍然存在，发送的独立授权边界没有在本轮实现。

元数据/正文的本地检索闭环已完成（schema 19 增加 `entries_fts_trigram` 支持 3 字符及以上 CJK/子串索引检索）。内容阶段已接入 MIME 原文去重、Part/Attachment/Document/Chunk、
文本提取、来源版本与可恢复解析任务；parser v3 另支持有界的 text-PDF 及 DOCX/XLSX/PPTX 提取，
可选离线 E5 语义/混合检索已接入。stdio MCP 适配器（`scripts/heed_mcp.py`）已实现并可用，
暴露搜索、读取、渲染（`heed_render_html` 为纯 Rust 沙盒化 HTML RPC；`heed_render_message` 为 Python 导出/PDF/PNG 后端）、邮箱列表（`heed_mailboxes`）、存储统计、批量读取、证据包、会话、附件、运行时状态、只读 `heed_backfill_bodies`
及 `heed_sync_once` 工具。OCR、非 Linux x86_64 沙箱及受控发送工作流仍待后续迭代，不声称语义理解已经完成。

```sh
cargo test -p heed-core
# 也可单独验证实际 CLI -> framed RPC -> core -> SQLite -> 输出的离线流程：
python3 scripts/test-agent-cli.py --core target/debug/heed-core
python3 scripts/test-content-cli.py --core target/debug/heed-core
```

测试使用临时合成邮箱，验证 Schema 输出、字段投影、过滤、BM25、中文子串、
分页与过期游标、缺失正文、Unicode 分段、索引更新/失活、读取不产生 Seen/open 事件、
参数错误和旧命令兼容。不是远端服务器互通、真实账户或语义质量评测。

可选语义检索增加 `index model`、`index semantic-status` 和 `document search --mode semantic|hybrid`，
纯任务仍通过 `index jobs/build/retry` 管理。构建、模型版本、恢复、分数和覆盖边界见
[本地语义检索](LOCAL_SEMANTIC_SEARCH.md)，冻结标注质量评测见 [评测说明](../eval/retrieval/README.md)。

本地 Seen、交互事件、草稿冻结与维护 RPC 的严格参数/结果契约，以及
`IDEMPOTENCY_CONFLICT`、`ENTRY_STALE` 等恢复语义见 [LOCAL_APPLICATION.md](LOCAL_APPLICATION.md)。
Tauri 和 CLI 保留同一组结构化错误字段；业务失败与传输断开分开处理。

## 取消当前网络任务

`tasks cancel` 要求 `--shared-core` 和已有在线 owner；只取消当前 IMAP 工作，保留队列及轮询。STORE 未知结果仍只读核对。正文、同步和 Seen 共用执行控制，详见 [REMOTE_EXECUTION](REMOTE_EXECUTION.md)。此命令不是暂停所有后台任务或撤回邮件。

`index background paused|running` 持久设置自动索引领取策略；`index background-status` 区分策略与当前 owner 是否启用自动处理。已领取工作可结束，显式 build 仍允许；见[后台智能运行时](BACKGROUND_INTELLIGENCE.md)。
