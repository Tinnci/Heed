# Linux 包验收摘要

2026-10-10 整理。历史包验证不认证当前源码；完整命令、包哈希、失败与截图归属见[原文归档](archive/README.md)及各证据目录。

## 构建与复验

先暂存当前 core，再构建并测试实际包内二进制：

```sh
bash scripts/stage-core-sidecar.sh
npm --prefix desktop run tauri -- build --bundles deb
python3 scripts/test-linux-package.py target/release/bundle/deb/Heed_0.1.0_amd64.deb
```

包路径随版本/架构调整。验证器需要 Linux、dpkg-deb、Python 3.14+、Node 24；只解包到临时目录，不安装包或运行维护脚本。
`test-backup.py --core /absolute/path/to/heed-core` 将所选二进制传给所有子流程，检查锁/覆盖拒绝、WAL 快照、缓存、搜索、事件、pending Seen 和冻结 submission。
实际 GUI、凭据和网络故障应使用隔离 profile、唯一合成凭据及 loopback 服务器，见对应运行器的 `--help`。

## 历史已验证范围

| 范围 | 证据 |
| --- | --- |
| 打包 core / FETCH / IMAP ID | [ID 修正](evidence/imap-client-id-fix/2026-09-29/README.md)、[FETCH 完整性](evidence/fetch-completeness/2026-09-29/README.md) |
| 默认/显式资料目录、WebView、relaunch | [资料调整](evidence/desktop-profile-adjustment/2026-09-29/README.md) |
| 设置/凭据/离线与网络恢复 | [账户恢复](ACCOUNT_RECOVERY.md)、[首次使用](SELF_USE.md) |
| 授权真实账号读取、搜索、单封 Seen | [读取试用](evidence/real-trial-reading/2026-09-29/README.md) |
| 真实 profile 离线/重启、flags 恢复、事件 | [恢复试用](evidence/real-trial-recovery/2026-09-29/README.md) |
| React 列表/Shell/reader 与视觉工程 | [裁决](../DECISIONS/README.md) |
| Windows ZIP/NSIS/签名与部分 GUI | [Windows 验收](WINDOWS_VALIDATION.md) |

历史真实试用是受控操作，不能替代维护者日常使用。Linux 结果不能关闭 Windows、安装/卸载、OS IME/读屏/DPI、用户视觉和正式发布门禁。
当前 core/CLI/前端源码的测试状态见 [CORE_REFACTOR_PROGRESS](CORE_REFACTOR_PROGRESS.md)；本次 core 改造尚无新的完整生产包平台验收。
