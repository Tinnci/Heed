# Windows 验收摘要

2026-10-10 整理。下列结果属于各证据所记录的历史包，不能认证当前 core schema 13/内容与共享 owner 改造。
完整运行参数、版本/包/载荷哈希、失败记录和逐项裁决见[原文归档](archive/README.md)。

## 构建与分发

在原生 Windows MSVC、C++ Build Tools、Node 环境中执行：

```powershell
.\scripts\build-windows.ps1 -Bundle portable
.\scripts\build-windows.ps1 -Bundle nsis
```

构建脚本使用 locked 依赖、暂存对应 sidecar 并运行测试；portable 目前仅 x64。编译不等于 GUI 验收，后者需要可用 WebView2。
普通 NSIS 明确采用 downloadBootstrapper / silent=true；便携包要求已有 WebView2，不自动安装。可选签名由 `windows-signing.psm1` 处理，不把开发证书等同正式 CA 或安全软件放行。
资料位置、系统凭据和 ZIP 移动边界见 [PROFILE_DIRECTORY](PROFILE_DIRECTORY.md) 与 `WINDOWS_PORTABLE_README.txt`。

## 历史验证索引

| 范围 | 结果与证据 |
| --- | --- |
| 原生构建 / 包内 core | 历史 MSVC/NSIS/ZIP、锁与离线恢复通过；[包摘要](PACKAGE_VALIDATION.md) |
| 连接/TLS | 双平台 16 场景与诊断保护；[原生传输](evidence/native-transport-review/2026-09-29/README.md) |
| Credential Manager | 唯一合成条目跨进程读取、替换、缺失与清理；[凭据](evidence/windows-credentials/2026-09-29/README.md) |
| 显式 profile GUI | 缓存读搜、Seen/备份/事件、进程中断重开；[GUI](evidence/windows-profile-gui/2026-09-29/README.md) |
| 应用自发恢复 | core 故障后 relaunch 与 profile 身份保持；[恢复](evidence/windows-core-relaunch/2026-09-29/README.md) |
| 首次设置 / 缺失凭据 / 登录拒绝更正 | 合成 GUI 与真实原生凭据、两次应用 relaunch、pending→confirmed；[账户恢复](ACCOUNT_RECOVERY.md)、[更正](evidence/windows-password-correction/2026-09-30/README.md) |
| 两个资料目录 | A→B→B→A、缓存/操作/事件/主题/WebView 分离；[切换](evidence/windows-two-profiles/2026-09-30/README.md) |
| 创建目录拒绝 | 原生 ACL 合成场景退出/清理；[拒绝](evidence/windows-profile-denial/2026-09-30/README.md) |
| 同资料 core 锁 | 等价路径拒绝、另库并发、正常/强杀释放；[锁](evidence/windows-profile-lock/2026-09-30/README.md) |
| sidecar 缺失 | 退出 101、原始 Windows error 2、数据保留及恢复；[启动](evidence/windows-sidecar-startup/2026-09-30/README.md) |
| 事件阶段 | CDP 六次宿主导出、opened 0/0/1/1/1/2、最终库身份/序号/时间保持；[阶段](evidence/windows-event-stages/2026-09-30/README.md) |
| SendInput 保护 | 有限 helper、身份/前台/按键状态/部分批次退出保护及无输入测试；[保护](evidence/windows-keyboard-guards/2026-09-30/README.md) |

## 开放门禁

- `native-keyboard` GUI 入口仍关闭；A5 严格模态圈焦/逐次 Escape、A6 原始批次与业务步骤关联、A4 原生因果及 A3/A8 独占可丢弃会话验收未完成。授权开关不能证明隔离。
- CDP 按键和 UIA provider 只证明各自范围；不认证 SendInput、硬件键盘、OS IME、实际读屏、DPI 或日用。
- 最新 core 的 Windows 共享 IPC、worker 等价资源限制和原生备份验收未完成；Unix 验证不替代它们。
- 安装/卸载、WebView2 缺失/下载失败、干净默认资料、现有 DB 权限拒绝、桌面双开/WebView 争用及错误呈现仍需分项验证。
- sidecar 启动友好诊断及 teardown error 1412 原因未解决；正式签名/EDR/真实服务商兼容与用户日用门禁仍开放。
- 默认 watcher 零通知不等于 OS 读取审计；截图、包、源码、原生日志保持独立归属，不将合成测试写成真实账号许可。
