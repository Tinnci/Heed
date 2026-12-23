# 共用本地应用服务

2026-10-11。Rust、SQLite；当前 schema 13，Seen 调度在 schema 11 引入。

CLI 与 GUI 的本地 RPC 现在走 `LocalService`，而不是分别在传输分发器中拼装数据库调用。
涵盖消息/优先级列表、旧式搜索、change log、同步状态、交互事件、Seen 意图、草稿冻结和操作记录查询，共 13 个用例。
`prepare-mail` 开发命令也复用同一准备与执行路径。Seen 执行由 `SeenStore` / `SeenRemote` ports 分开，后台运行时与 `flush-seen` 共用有界服务；远端同步、SMTP 和 Sent APPEND 仍有独立执行与恢复规则。

```mermaid
flowchart TD
  Clients[CLI / GUI] --> Runtime[CoreRuntime]
  Runtime --> Prepare[PreparedLocal：严格校验 / 纯 MIME 构建]
  Prepare --> App[LocalService]
  App --> Port[LocalStore：完整查询或原子事务]
  Port --> SQLite[SQLite adapter：原有身份与事务约束]
  Runtime --> Plan[短暂持锁取得 ProfileBackup]
  Plan --> Snapshot[独立只读 SQLite 连接：VACUUM INTO]
  Snapshot --> Publish[0600 临时文件 / 同步 / 发布完成文件]
```

## 事务与身份

- 未知字段、错误类型、非法分页、过长 ID、未知交互种类和无效草稿，在写入前拒绝。校验与 MIME 构建发生在共享数据库 mutex 外。
- Seen 的 command ID 检查、当前 UIDVALIDITY/active 检查、入队和 change log 仍在一个事务内。
- 相同 ID、相同意图返回原记录；不同意图返回 `IDEMPOTENCY_CONFLICT`。历史操作重放先读取原收据，再决定是否需要新意图；不会因为条目已过期而丢失未知结果。
- 新意图指向旧条目返回 `ENTRY_STALE`。shown/opened/priority 反馈不会标记远端 Seen。
- 草稿 intent hash、Message-ID、MIME hash 与原始 MIME 一次冻结。重放不会替换载荷，也不会将 `outcome_unknown` 重新变成 prepared。这个用例不执行 SMTP。
- `LocalStore` 接收完整命令；没有把事务拆成可被传输层任意组合的多次写入。

## Seen 执行与调度

- 每批最多 16 条；20 秒共享截止时间也覆盖 DNS/连接/TLS/命令 I/O，每次认领前检查停止信号。远端调用不持数据库 mutex；[网络预算与取消](REMOTE_EXECUTION.md)说明 watchdog、DNS 固定容量及平台限制。
- 同一 entry 按持久 `queue_sequence` 串行；不同邮件独立推进。读取、搜索、优先级和操作查询按同一序号投影最新意图，系统时钟回拨及 VACUUM 不改变顺序。
- 认领前保存尝试次数与保守重试截止时间；一般失败退避 10→20→40→80→160→300 秒。完成失败后重新计算截止时间；进程重启不清零。失败码只保存 `imap_seen_failed`、`imap_seen_unknown`、`imap_login_rejected`。
- LOGIN 被拒时停止本批，并持久设置账户/邮箱 30→60→120→240→300 秒冷却，后续邮件不能绕过。该冷却用于 Seen 执行；邮件同步仍有自己的退避策略。
- STORE 前必须先提交 `in_flight`；落库失败就不发送。未知结果只读取 flags 核对，绝不重新 STORE；其后同一邮件的意图等待，不阻塞其他邮件。
- Seen 唤醒不触发整轮邮件同步；定时同步与显式 `sync_now` 保持独立。待办超过一批时后台自动续批，每批之间释放 owner 活动门闩。
- schema 10→11 事务迁移增加调度表和持久队列序号，并刷新读取/优先级 revision；保留原操作 ID、状态、事件、MIME 和向量。旧 core 不支持 schema 11，回退须使用升级前备份。
- `flush-seen` 每次只执行一个有界批次，输出尝试过的操作收据；全部仍在退避时可无输出。未知结果不会因再次运行命令而被重发。

`scripts/test-seen-scheduler.py` 使用实际 core 与合成 loopback peer，覆盖丢回包、读取失败、跨邮件推进、同邮件顺序、重启退避、LOGIN 冷却、16 条批次、后台续批和唤醒分离；杀进程边界验证 `in_flight` 恢复 unknown 后只有一次 STORE。Rust 另验证停止检查、STORE 前落库失败、时钟回拨/VACUUM、迁移以及含调度元数据的备份。Unix owner 验证在空闲退出时完成当前批、保留剩余待办并释放独占锁；[压缩证据](evidence/core-refactor/2026-10-10-seen/README.md)。

## 契约与错误

`shared/core-protocol.json` 给这些方法发布 input/output Schema；`application_local` 标记由 core 分发器读取。
成功字段保持兼容；旧接口过去会忽略未知参数、钳制非法 limit，现在会明确拒绝。
缺省/省略/null 的整份 params 仍按 `{}` 处理，必填字段照常校验。字符串资源预算按 UTF-8 字节计，Schema 用 `x-maxUtf8Bytes` 标明；整个请求仍受 4 MiB 帧上限限制。
MIME 地址还需要通过实际邮件地址解析器，Schema 的字符串约束不能替代这一步。

错误的 `data` 保留 `code`、`retryable` 和 `suggested_action`。参数错误使用 JSON-RPC `-32602`，类型化业务失败使用 `-32000`；未知内部错误使用 `-32603`。
新增稳定码包括 `IDEMPOTENCY_CONFLICT`、`ENTRY_STALE`、`LOCAL_STORE_FAILED`、`LOCAL_IO_FAILED`、`ONLINE_REQUIRED`、`LOCAL_TASK_TIMEOUT`。
SQLite Busy/Locked 映射为可重试 `CORE_BUSY`，存储故障不会把 SQL、参数值或邮件内容暴露到错误文本中。

Tauri `core_rpc` 原样传递结构化应用错误；协议错误才使连接失效。前端转换为带恢复字段的 Error，原来的错误展示仍可读。
旧 core 没有 error.data 时保留 message，并采用不可自动重试的 `CORE_ERROR`。
宿主传输故障使用 `CORE_TRANSPORT_FAILED`，要求检查操作收据，不暗示可以自动重试远端写入。

## 不占用数据库 mutex 的备份

`backup_database` 在 profile 内的 backups 目录生成快照，不接受调用方指定路径。
取得备份计划只短暂持有数据库 mutex，实际 SQLite 复制在独立只读连接执行；包含已提交但未 checkpoint 的 WAL 数据。
同一运行时最多执行一个备份，重叠请求返回 `CORE_BUSY`。其他客户端的本地读取仍可完成。

SQLite VM 每 1000 步检查 60 秒合作式截止时间；busy wait 最多 3 秒。超时/失败关闭预留文件句柄并清理 `.part`，成功同步文件后用不覆盖目标的 hard link 发布。
它不是强制终止操作系统文件 I/O 的保证；磁盘挂起等情况不受 SQLite 进度回调控制。
默认 GUI 宿主仍串行发送同一个连接的 RPC，所以“其他客户端可读”不能解释成一个 GUI 连接已经支持并行调用。
Windows 的句柄清理顺序已处理，但本阶段没有在 Windows 原生环境执行备份验收。
CLI 的 `backup --output` 仍是原有独占开发命令，尚未迁移为共享 owner 的任意路径复制。

## 验证

- `scripts/test-local-application.py` 对实际二进制执行全部 13 个本地用例，验证发布的输出 Schema、未知字段拒绝、幂等冲突、旧 epoch、新旧未知结果收据、冻结载荷和事件导出。
- Rust 快照测试验证超时清理与重试；逐表比较原文、来源版本、MIME part、附件、Document/Chunk、解析任务、模型元数据、embedding 任务及向量字节。测试向量仅为存储 fixture，不代表真实模型质量。
- 共享 owner 黑盒测试复制 192 MiB 合成数据，观测 `.part` 后请求第二次备份和消息读取：第二次备份返回 Busy，读取在第一份快照完成前返回；最终 integrity_check 为 ok。
- 桌面宿主/前端测试覆盖结构化错误字段、旧 core 字符串及畸形错误包；没有连接真实邮箱或发送邮件。

邮件同步/SMTP/Sent 已有独立应用服务和完整事务 ports。SMTP 强制中断、SMTP/Sent RPC 活动任务注册、Windows 原生验收和配置生命周期仍待推进；见[远端执行](REMOTE_EXECUTION.md)。
