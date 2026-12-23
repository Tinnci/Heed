# 本地内容与解析流水线

2026-10-11，当前 schema 13、parser version 2，Rust core + SQLite。此阶段把内容事实和派生产品分开，接入可运行的 CLI/GUI 共用 RPC；可选本地语义/混合检索已落地，后续正文与附件智能目标见[架构路线图](INTELLIGENCE_ROADMAP.md)；该路线图是规划，不代表未来能力已完成。

```mermaid
flowchart LR
  Fetch[有界 IMAP PEEK / 显式本地 eml] --> Raw[MIME 原文字节：SHA-256 去重]
  Entry[邮箱条目：账户 / mailbox / UIDVALIDITY / UID] --> Ref[entry_sources：来源引用与版本]
  Ref --> Raw
  Raw --> Job[持久 parse_mime 任务]
  Job --> Child[独立解析进程：不持有数据库]
  Child --> Publish[校验来源哈希 / 解析器版本 / 任务租约]
  Publish --> Parts[MIME Part / Attachment / Document / Chunk]
  Publish --> Body[现有规范化正文投影]
  Parts --> API[内容清单 / 文档分块 / 附件分块]
```

## 事实、身份与来源

- `mime_sources` 按原始 MIME 字节 SHA-256 去重；`entry_sources` 把邮箱条目映射到来源和单调来源版本。RFC Message-ID 不充当邮箱条目或内容去重主键。
- `mime_parts` 保存 part key、父节点、媒体类型、编码状态和来源偏移。根 MIME 的偏移单位是原文字节；嵌套 message 的坐标标为 `decoded_part:PART_KEY`，不冒充根原文坐标。
- `attachment_blobs` 按解码后字节哈希去重，`attachments` 保留各 part 的身份。附件文件名只是未可信元数据，不用于创建文件或拼接路径。
- `documents` 保存提取文本、原始字符数和截断状态；`content_chunks` 使用每段 1000 个 Unicode codepoint、重叠 100 个字符的定位。ID 包含来源、解析器版本及定位信息，可以复现。
- schema 8 → 9 在事务内迁移原文；通过 SQLite Blob 分块计算哈希，并在 SQLite 内复制字节。旧 `message_content` 变为读取兼容视图，不再重复保存原文。邮箱 ID、UID 关系、正文版本、用户反馈以及远端操作状态保留。
- 新原文或独立正文更新使旧来源关联失效。任务只发布到仍引用该来源的 active 邮件；租约 token 防止重启前的旧执行者完成新任务。读取可传 `if_source_version`，跨来源续读返回 `CONTENT_CHANGED`。

`normalized_body` 保留原有邮件正文阅读/搜索用途。Document 的 `indexed_chars` 表示已保存的文本投影长度；它不是向量覆盖率。附件 Document/Chunk 已存储并维护 FTS 投影，`document search` 已开放正文/文本附件的 chunk 搜索。原 `mail search` 仍只检索邮件规范化正文，因此它的 `attachments_indexed` 保留 false；`content` 单独报告可提取附件文档、chunk 数和搜索能力。

## 运行入口

先用 `message list` 获取真实的本地 entry ID。以下离线导入入口仅作用于显式指定的本地文件和现有条目：

```sh
# 保存原文并排队；不联网、不设置 Seen。
target/debug/heed-core cache-mime /absolute/path/mail.db ENTRY_ID /absolute/path/source.eml
# 保存原文并立即在子进程解析。
target/debug/heed-core ingest-mime /absolute/path/mail.db ENTRY_ID /absolute/path/source.eml

python3 scripts/heed-cli.py --db /absolute/path/mail.db index jobs
python3 scripts/heed-cli.py --db /absolute/path/mail.db index build --limit 1
python3 scripts/heed-cli.py --db /absolute/path/mail.db index retry JOB_ID
python3 scripts/heed-cli.py --db /absolute/path/mail.db message content ENTRY_ID
python3 scripts/heed-cli.py --db /absolute/path/mail.db document search --query handover --mailbox INBOX --limit 10
python3 scripts/heed-cli.py --db /absolute/path/mail.db document search --query 验收 --mode substring
python3 scripts/heed-cli.py --db /absolute/path/mail.db document get ENTRY_ID DOCUMENT_ID --max-chars 4000
python3 scripts/heed-cli.py --db /absolute/path/mail.db attachment get ENTRY_ID ATTACHMENT_ID --max-bytes 32768
```

`document search` 在 chunk 上做字面词项 AND / BM25 或 substring 查询，支持账户、邮箱、发件人、时间和有效 Seen 过滤；返回 entry/document/chunk/part、来源版本及完整 chunk 字符区间。游标同时绑定邮件与内容 revision，并与 `mail search` 分隔；解析发布或语料变化使旧游标失效。重复解析、shown/opened 和 priority 反馈不打断分页。FTS 仍使用全局 chunk 语料统计，包含保留的历史产品。查询是每 chunk 匹配，跨 chunk 分散的词项不保证同时命中。

`document get` 返回 Unicode codepoint 偏移、document locator、来源/解析器版本、文本截断状态。`attachment get` 返回 base64 的解码后原始字节，偏移按字节计算；不隐式写入附件文件。后续请求使用返回的 `next_offset` 和 `--if-source-version`。输出始终包含未可信来源标记。

GUI 的 `fetch_body` 和开发命令 `fetch-body` 也通过同一内容服务保存原文、隔离解析、发布正文；GUI 显示纯文本正文，并可显式打开本地附件文本、选择文档/页和分页续读；全局附件搜索界面仍待实现。原文保存后即使解析失败仍可检查内容清单与任务状态。

Unix 共享 owner 启用时自动逐个处理任务；默认独占 stdio 模式通过 `index build` 显式处理。解析和 IMAP I/O 不持有数据库 mutex；领取、提交和短读取才持锁。正文抓取和解析共用一个内容任务槽，占用时显式请求返回可重试 `CORE_BUSY`。每批最多 1–100 个任务，默认 1；20 秒后停止领取新任务，当前解析最多再运行 15 秒；embedding 冷启动与推理另有 45/15 秒上限，返回 `budget_exhausted` 供调用方继续排批。owner 空闲关闭会等待正在执行的解析结束，再停止调度、释放 profile 和移除 socket。

`cache-mime`/`ingest-mime` 是独占开发入口，不能直接打开已由共享 owner 持有的 profile；先等待 owner 空闲退出。它们不会被桌面 RPC allowlist 暴露。

## 恢复与预算

任务状态为 `queued → running → succeeded / failed / obsolete`。`cancel_index_jobs` 将 queued/running 持久标记为 failed/TASK_CANCELLED 并清除租约，阻止迟到发布；取消后只允许显式重试。重启后 running 恢复 queued，并更换租约；连续三次进程中断后标记 failed。确定性的解析错误不自动无限重试，`index retry` 仅显式重排当前来源的失败/过期纯派生任务，重置该轮 attempts。解析器版本升级会为仍活跃的来源创建新版任务。

这套规则不适用于 Seen、SMTP 或 Sent append。它们继续保留现有未知结果与确认语义，解析重试不会触发任何远端操作。

| 边界 | 上限/行为 |
| --- | --- |
| IMAP 接收 | 先获取 RFC822.SIZE；超过 25 MiB 不请求正文。范围 PEEK 限制 25 MiB + 1 字节，接收缓冲另有总预算，抵御不合规 peer；返回字节数须与预检一致。 |
| 本地 MIME | 25 MiB；旧库中更大的原文保留，任务直接报 CONTENT_TOO_LARGE，不整块载入解析器。 |
| 派生内容 | 512 parts、嵌套深度 16、累计解码 32 MiB；每文档最多 1 Mi 字符、全部文档最多 8 Mi 字符，截断会标明；最多 10000 chunks。 |
| 解析子进程 | 墙钟 15 秒、IPC 输出 64 MiB。Unix 另限制地址空间 512 MiB、CPU 10 秒、core dump 和普通文件写入大小；超时/超输出杀掉解析进程组并回收。 |
| RPC | 整帧 4 MiB；文档每次最多 32000 字符，附件每次最多 256 KiB。 |

解析进程不继承 `HEED_*` 环境凭据，也不持有 profile 数据库句柄。当前解析不执行脚本、附件程序或远程 HTML 资源；Linux x86_64 解析 worker 必须成功安装 seccomp allowlist、no_new_privs 并关闭继承描述符后才解析，禁止文件打开、网络和进程创建；安装失败则失败关闭。其他平台不具备等价限制，PDF 为 unavailable。embedding worker 的资源限制不等于权限沙箱。

现有提取器支持纯文本和 HTML 转文本、MIME 文本附件与嵌套邮件。Linux x86_64 受限 worker 支持文本 PDF（8 MiB / 100 页），保留页号；其他平台 PDF 为 unavailable，Office、图片/OCR 等标为 unsupported；编码异常和截断单独报告。`index status.content` 按 active 邮件的唯一来源统计解析、文档、附件、未支持 part 和截断数量。旧版本派生产品和不再引用的原文暂保留，尚无 GC/配额清理。

## 验证与后续

- `core/tests/content_pipeline.rs`：真实解析子进程、确定性 ID、去重、字节/Unicode 定位、来源替换、租约过期、三次中断上限、超时/崩溃/输出超限，以及不持有数据库锁。
- `scripts/test-content-cli.py`：实际 CLI → RPC → SQLite、严格输出 Schema、v8 迁移/超大旧原文、未知结果和反馈保留、显式重试，以及共享 owner 自动处理。
- `core/tests/imap_budget.rs`：真实 TCP peer 的大小预检、UID/UIDVALIDITY、PEEK、不结束的 literal、大小不一致和 greeting 接收预算。
- 既有 FETCH 边界集成测试继续覆盖分页完整性、MIME 保留/删除和自动同步 worker。

schema 10 的固定离线 E5 模型、版本化向量、embedding 任务与 FTS + vector + RRF 已接入，
独立冻结标注评测已运行；详见 [本地语义检索](LOCAL_SEMANTIC_SEARCH.md)。
下一阶段继续 PDF 格式覆盖、其他平台受限提取、Office/OCR 提取器、GC/配额、剩余应用用例与共享 owner 的在线配置生命周期、
公平调度和 Windows IPC；当前没有完成这些项目。

后续目标按[智能架构路线图](INTELLIGENCE_ROADMAP.md) G00–G03/G08 推进，保留现有来源与租约 fence，现有完整事务 ports、独立控制、持久取消和 Linux 文本 PDF 已完成有限实现；剩余格式、平台限制、公平调度与生命周期功能仍按路线图推进。

共用 API 契约、独立控制通道、可持久取消、提取覆盖状态和运行诊断详见[六项架构跟进](ARCHITECTURE_FOLLOWUPS.md)。

自动处理支持持久 pause/resume admission 控制；暂停不取消已领取任务、不影响显式 build，取消仍需使用独立入口。契约、CLI 和边界见[后台智能运行时](BACKGROUND_INTELLIGENCE.md)。
