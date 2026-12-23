# 本地语义检索

2026-10-11，当前 schema 13（语义存储在 schema 10 引入）。保留 Rust、SQLite 和现有 CLI/GUI RPC；可选的
`local-embeddings` 构建支持离线 E5 推理。普通读取、解析和词法检索无需模型。

## 安装与使用

```sh
cargo build -p heed-core --features local-embeddings
# 显式下载固定版本公开模型；不访问邮箱或上传邮件。
python3 scripts/install-embedding-model.py --destination /absolute/path/models/e5-small
python3 scripts/heed-cli.py --db /absolute/path/mail.db index model /absolute/path/models/e5-small
python3 scripts/heed-cli.py --db /absolute/path/mail.db index build --limit 100
python3 scripts/heed-cli.py --db /absolute/path/mail.db index semantic-status
python3 scripts/heed-cli.py --db /absolute/path/mail.db document search --mode hybrid --query 如何更换登录密码
```

模型资产约 487 MB，独立于 profile 保存。安装器校验固定字节数和上游哈希，
成功后原子发布目录，拒绝覆盖已有目录。core 只接受当前支持的固定 manifest identity，
配置和 worker 初始化均校验文件 SHA-256；不隐式下载模型，不调用 embedding API。
推理依赖的 ONNX Runtime 是构建依赖，首次 feature 构建可能下载预编译库。

使用 `--shared-core` 可复用 Unix owner 的常驻模型 worker；独占 stdio 每次命令退出
会释放模型进程。配置属于 profile，CLI/GUI 共用。普通构建仍可读取已配置 profile，
`index semantic-status.available_in_binary` 为 false，语义推理返回 `MODEL_UNAVAILABLE`。

## 模型与来源

- 模型：[intfloat/multilingual-e5-small](https://huggingface.co/intfloat/multilingual-e5-small)，
  revision `614241f622f53c4eeff9890bdc4f31cfecc418b3`，384 维，mean pooling + L2。
- manifest identity 同时绑定权重、tokenizer/config 文件哈希、前缀、token 上限、
  重叠、pooling 和归一化。当前 ID 为
  `c810b571b31b1c090964afcc28534f3fef534d8b4b629f3450c9eca591cc83d3`。
- 中英文均加 `query: ` / `passage: `。每次推理最多 512 tokens，按真实 tokenizer
  计数分窗、重叠 64 个 Unicode codepoint；每个窗口保存相对 chunk 字符范围。
  全文覆盖、维数、有限数和向量范数均需通过校验，不能以静默截断代替索引。

## 数据流与恢复

```mermaid
flowchart LR
  Chunk[来源 / parser 版本绑定的 Chunk] --> Job[embedding_jobs：chunk + model]
  Model[固定模型 manifest] --> Worker[离线常驻推理子进程]
  Job --> Worker
  Worker --> Fence[检查租约 / 当前来源 / parser / active model]
  Fence --> Vector[SQLite float32 窗口向量]
  Query[query 前缀] --> Worker
  Vector --> Scan[锁外 exact cosine / 短锁分批读取]
  Scan --> Rank[每封邮件最佳 chunk / 可选 RRF]
  Rank --> Result[revision 校验 / 来源 locator / 有界输出]
```

schema 9 → 10 为增量事务迁移。向量按 chunk、model 和窗口坐标唯一保存，
不同版本不混用；替换原文不会让旧任务覆盖新来源。任务 queued/running/succeeded/
failed/obsolete、租约、中断最多三次和显式重试与 MIME 派生相同，独立于远端操作。
`index jobs/build/retry` 同时覆盖两类纯任务，批内和跨 owner 单任务批次交替尝试解析和 embedding；先预约 worker，再领取租约。

owner 每秒尝试一个任务；显式批处理 20 秒后停止领取新任务，当前工作可继续完成。
模型初始化最多 45 秒、单请求最多 15 秒，最长批处理留在共享传输 90 秒期限以内。
推理子进程无数据库句柄、不继承 `HEED_*` 凭据；Unix 地址空间 4 GiB、推理线程 2，
禁止 core dump 和普通文件写入，退出/超时回收进程组。没有累计 CPU 时间限制，
以每次请求墙钟限制处理常驻进程。完整文件系统/网络权限沙箱及 Windows 等价限制尚未实现。

## 检索语义与边界

- `semantic` 对当前模型、当前 parser、active 来源做 exact cosine；SQLite 每批
  返回最多 256 个向量/条目关联，计算不持数据库 mutex，不把全部向量载入内存。
- `hybrid` 将语义和 BM25 的邮件排名以 RRF（k=60）相加；BM25 候选窗口最多
  5000 chunks、500 邮件，语义/最终窗口最多 500 邮件。每封邮件仅返回一个证据 chunk。
- 账户、邮箱、发件人、时间和有效 Seen 过滤在向量扫描和词法候选查询中一致应用。
  相同来源在不同 mailbox 的条目保持独立身份。
- 游标绑定 profile、查询、过滤、邮件/content/semantic revisions；计算中修改数据
  返回 `CURSOR_STALE`。不同检索模式和普通 chunk 搜索游标不能互换。
- exact scan 超过 20 秒或 250000 向量/条目关联返回 `SEARCH_BUDGET_EXCEEDED`，
  要求缩小范围；不以不完整扫描宣称无结果。`scan_complete` 仅指已有向量，
  不代表远端邮箱或所有可解析内容均已索引。
- `relevance.components` 提供语义/词法 rank、cosine、RRF k 和模型 ID；分数不是概率。
  当前没有校准后的拒答阈值，因此无关查询也可能返回候选，调用方必须回读证据。
- 内容搜索单条摘要元数据最多 16 KiB，超限在重复复制前返回 `RESPONSE_TOO_LARGE`；
  不静默跳过该邮件。整帧仍有 4 MiB 上限，可使用单封读取入口检查原始元数据。
- `index status.content.semantic_indexed` 仅在所选 active 唯一来源的全部已提取 chunks
  完成当前模型任务时为 true；`index semantic-status` 是整个 active profile 的向量状态。
  这不涵盖未同步邮件、未抓取正文、unsupported 或截断文本。原 `mail search` 仍是词法正文检索。

当前只支持这一固定模型，尚无 ANN、reranker、GC/配额清理或语义搜索 GUI。
GUI 已支持本地附件文本和页/字符续读；全局附件检索与语义搜索界面仍待实现。

## 验证

`core/tests/semantic_pipeline.rs` 的常规测试独立验证版本隔离、过期租约、三次中断、
显式重试、非法向量回滚、source 替换及共享来源过滤；它们不作为模型质量证据。
安装模型后可显式运行两个真实推理测试：

```sh
HEED_TEST_EMBED_MODEL_DIR=/absolute/path/models/e5-small \
  cargo test -p heed-core --features local-embeddings --test semantic_pipeline -- --ignored
```

冻结标注检索评测和局限见 [评测说明](../eval/retrieval/README.md)。

## 后续智能目标

[智能架构路线图](INTELLIGENCE_ROADMAP.md) 的 G04–G06 区分检索、模型执行与证据化分析。当前一封邮件只返回一个最佳证据 chunk，不能直接当作完整分析上下文；未来将提供有界多段证据选择、独立校准/评测和版本化分析结果。生成式分析与新模型适配尚未实现。

自动处理支持持久 pause/resume admission 控制；暂停不取消已领取任务、不影响显式 build，取消仍需使用独立入口。契约、CLI 和边界见[后台智能运行时](BACKGROUND_INTELLIGENCE.md)。
