# 远端执行预算、取消与结果边界

2026-10-11。Rust core，当前 schema 13；CLI/GUI 使用同一运行时与 RPC 契约。

## 预算

| 设置/任务 | 当前行为 |
| --- | --- |
| `HEED_IMAP_OPERATION_TIMEOUT_SECONDS` | 默认 60，范围 1..300；同步、probe 和开发扫描共享整次操作的单调时钟截止时间 |
| Seen 批次 / 正文 FETCH | 使用配置值与 20 秒的较小值；Seen 仍最多 16 条/批 |
| `HEED_IMAP_READ_TIMEOUT_SECONDS` | 默认 30，范围 1..300；保留单次 socket 读写超时，与整次预算并存 |
| 连接与 TLS | DNS、解析后的地址连接、greeting、STARTTLS、TLS、LOGIN 及后续命令共用预算；回退全扫描不重新计时 |
| 停止阻塞 I/O | watchdog 每最多 25ms 检查令牌/截止时间，关闭本操作拥有的 socket；非阻塞 TCP 连接等待也检查令牌，不反复重建连接限制 RTT |

网络 I/O 不持数据库 mutex。同步取得数据库锁后再次检查预算，未完成 FETCH 页不提交；不完整区间不确认删除或推进历史游标。正文必须完整成功后才能进入缓存/解析流水线。
已经完成核对的 Seen flags 不因可选 LOGOUT 超时而失去已知结果。

DNS 使用每进程一个工作线程、最多一个待处理请求；IP 字面量直接绕过系统解析。调用方按预算/取消返回，过期排队请求在解析前丢弃。
系统 `getaddrinfo` 本身不能在进程内强杀：若其卡住，会占住唯一工作线程；队列满时返回 Busy，之后的本地读取和 IP 连接仍可进行。不会按重试次数持续增加解析线程。必要时修复 DNS 并重启 owner。

这些机制受操作系统调度、socket shutdown 及本地事务完成影响，不是实时系统保证；不会强行中止已经开始的 SQLite 提交或文件 I/O。Windows 已保留跨平台实现，但本阶段只在 Linux 原生执行。

## 取消契约

`cancel_remote_work` 无参数，要求在线 owner；结果为 `{"cancelled": 0..2}`，只计算这次调用时仍活动的同步/Seen 批次和正文网络任务。参数、结果 Schema 在 `shared/core-protocol.json`，桌面 allowlist 与 hello capabilities 共用该契约。

```sh
python3 scripts/heed-cli.py --db /path/to/mail.db --shared-core tasks cancel
python3 scripts/heed-cli.py schema tasks.cancel
```

CLI 要求已有配置 IMAP 的共享 owner；旧 owner 缺少能力时返回 `CAPABILITY_UNAVAILABLE`。离线 RPC 返回 `ONLINE_REQUIRED`。取消不暂停轮询、不删除持久意图、不撤回已发送 STORE，也不取消解析、embedding 或备份。后续任务获取新令牌，可通过 `sync_now` 继续。

STORE 的持久 `in_flight` 边界之前取消保留 pending；跨过边界后仍按 `outcome_unknown` 处理，只读取核对，绝不盲目重发。后台同步记录 `imap_cancelled` / `imap_deadline_exceeded` / `imap_resolver_busy`；正文 RPC 保留 `REMOTE_CANCELLED` / `REMOTE_TIMEOUT`，resolver 满映射 `CORE_BUSY`。执行器适配边界按 transport/TLS/protocol/login 等类型分类并脱敏；RPC 未分类为控制错误的远端失败返回新增 REMOTE_FAILED，retryable=false。

共享 owner 配置 fingerprint 包含有效操作/读写超时；带配置连接时不能静默改变它们。无配置附加的 CLI 继承已有 owner 设置。调整环境变量需要 owner 退出后重新启动。
正常 GUI/stdio 连接仍串行 RPC；新增父进程认证的独立 loopback 控制通道绕过正常 RPC mutex，共享代理使用另一 owner 连接。GUI 的停止本地索引按钮调用 cancel_index_jobs；远端取消使用 cancel_remote_work，两者语义分离。通道仅允许这两个取消方法及 get_runtime_status，详见[架构跟进](ARCHITECTURE_FOLLOWUPS.md)。

## 证据与剩余范围

`scripts/test-remote-control.py` 验证实际 core 的滴流截止、STORE 前后取消、区间删除 fence、双网络任务取消、正文缓存保持、非法预算提前拒绝和 owner 配置绑定。Rust 验证 DNS 固定容量、取消调用方、greeting 滴流以及隐式 TLS/STARTTLS 握手取消；Linux 原生 TLS 信任矩阵 16 场景通过。[压缩证据](evidence/core-refactor/2026-10-10-remote/README.md)。

同步、SMTP、Sent 已分别有应用服务与完整事务 ports，库级 CoreRuntime 显式接收 worker executable；见[架构评审](CORE_ARCHITECTURE_REVIEW.md)。服务不接收任意 Database 回调，shared adapter 在取得锁后再次检查控制令牌。

SMTP 的 controlled entrypoint 在阶段边界检查取消，并设置剩余预算的 socket timeout；lettre 的同步 DNS/读写没有 IMAP watchdog，因此不能承诺卡住的 DNS 或滴流读取被整次截止时间强制打断。Sent 使用同一受控 IMAP connector，包含身份协商、整次预算及 socket 中断。SMTP/Sent 没有加入现有 RPC 的活动任务注册表，GUI 的索引取消入口不取消这些远端操作。

SMTP DATA 邮件字节与 Sent APPEND 前必须先提交 outcome_unknown；事务失败或随后取消不得发送字节。跨过边界后取消/丢回包保持 unknown，已知 accepted/saved 不因之后取消而丢失。SMTP unknown 不自动重发；Sent reconcile 只读查找并比对固定 MIME，唯一匹配为 saved，歧义为 conflict，无匹配保留 unknown，绝不据此 APPEND。应用边界与真实 loopback Sent 测试覆盖这些路径。

Windows 原生验收、SMTP 强制中断、配置生命周期及默认共享 owner 验收继续留在目标队列。此机制未改变发送授权或远端邮件事实的身份/事务约束。
