# 指定桌面资料目录

Linux 和 Windows 桌面可通过 `HEED_PROFILE_DIR` 指定可无损传递的 Unicode 原生
绝对文件系统路径。未设置时保留系统默认目录和窗口行为。空值、相对路径（Windows
包括 `C:profile`、`\profile`、`/profile`）、Unix 非 UTF-8 或 Windows 无效 UTF-16
在窗口/core/配置/凭据读取前以 exit 2 拒绝，不回退。程序不 trim 空格、不展开 `~`
或环境占位符、不更改工作目录。macOS 暂不支持此覆盖，会明确拒绝。

Linux 示例（路径只作用于此次启动及应用内重启）：

```sh
HEED_PROFILE_DIR="/absolute/path/Heed profile" /path/to/heed-desktop
```

Windows PowerShell 示例（需包含此功能的新构建）：

```powershell
$env:HEED_PROFILE_DIR = Join-Path $env:USERPROFILE 'Heed profiles\试用'
& 'C:\Path\To\heed-desktop.exe'
# 恢复默认启动时，在启动终端中执行：
# Remove-Item Env:HEED_PROFILE_DIR
```

应用内重启继承启动环境。从同一个终端重开，或再次指定同一路径，才能继续使用该
资料；以后从普通快捷方式启动不会自动记住本次选择。要恢复默认启动，从启动环境
移除 `HEED_PROFILE_DIR`；这不会删除或迁移任何已有资料。该目录与普通
资料目录一样包含邮件和事件，应按本地邮件数据保护，备份方法见
[DATABASE_BACKUP](DATABASE_BACKUP.md)。不要在进程仍运行时移动目录。

| 平台 | 默认资料根（数据库、配置、备份、导出） | 默认 WebView 位置 |
| --- | --- | --- |
| Linux | `$XDG_DATA_HOME/dev.heed.mail`，未设置时为 `~/.local/share/dev.heed.mail` | 同一默认资料根，由 Tauri/WebKit 管理 |
| Windows | 系统 Known Folder 的 RoamingAppData 下 `dev.heed.mail`（通常 `%APPDATA%\dev.heed.mail`） | LocalAppData 下 `dev.heed.mail`（通常 `%LOCALAPPDATA%\dev.heed.mail`） |

Windows 通过系统 Known Folder API 解析默认路径，修改 `APPDATA` 环境变量不能保证
隔离默认资料。显式模式在创建首个 WebView 前选择下列位置，所有自动创建的配置窗口
共享 `webview/`；配置中 `create=false` 的窗口不会因此自动创建。

| 内容 | 显式目录内的位置 |
| --- | --- |
| 邮件库、同步状态、操作和事件 | `heed.db`、`heed.db.lock`、`heed.db-wal`、`heed.db-shm` |
| 默认非密码配置 | `imap.json` |
| 数据库备份、完整事件导出 | `backups/`、`exports/` |
| WebView 持久状态和缓存 | `webview/` |

`HEED_IMAP_CONFIG` 优先于所选或默认资料内的 `imap.json`，只改变配置输入，不改变
数据库/WebView/备份/导出位置。外置配置必须包含有效的 `account_id`、`mailbox`、
`host`、`port`、`username`、`transport`；字段规则与首次设置相同。
**只要设置了该覆盖，就禁止首次设置写入另一份配置或密码**；有效配置仍可使用
“更新登录密码”更新其账号。文件缺失、不可读、JSON 无效、缺字段或字段无效时，
界面提示修正或移除 `HEED_IMAP_CONFIG` 后重启，保留离线缓存访问，不显示首次设置
表单。未设置覆盖时，首次设置保存到当前资料的 `imap.json`。

不存在的显式根目录及 `webview/` 会先建立：Linux 即使 `umask 022` 也采用 `0700`；
已有目录和父目录权限不被 chmod，Windows 使用所选当前用户目录的继承 ACL，不修改
安全策略。配置/备份/导出保留既有私密文件权限，密码不序列化；不承诺数据库或 WebView
加密。根路径是文件、父目录不可用/不可写或 `webview/` 冲突会在 core 启动前失败，
Linux 可从终端 stderr 看到 `HEED_PROFILE_DIR` 诊断；Windows release 无控制台，
其 GUI 错误展示仍待平台验收。后续 WebView 创建失败也不启动可写 core。

仅支持可信、当前用户拥有且满足 SQLite 锁和备份/导出 hard-link 发布要求的本地
文件系统。网络共享、同步盘、设备路径、软链接/junction 指回旧资料不构成本次隔离
保证，绝对路径可解析不代表该文件系统已验收。同一资料的单写者约束仍由 core 执行。

系统凭据仍按 `dev.heed.mail.imap` 和本地 `account_id` 查找，**不同资料目录中相同
账号名会共用凭据**。`HEED_IMAP_PASSWORD` 环境覆盖仍优先于系统凭据；删除目录不会
删除凭据。改变资料目录不隔离系统凭据库。合成验收应清除继承的其他
`HEED_*` 设置，使用唯一合成账号或隔离的系统用户；不要复制真实配置到测试资料。

数据库备份仅含数据库，不含 `imap.json`、WebView 或系统凭据。恢复在线使用仍需单独
配置及凭据，复制资料目录不是完整可携邮箱。不自动迁移、覆盖或清理旧资料。
回退也不删除数据：旧 desktop 若未实现此选项，会忽略该环境变量，不能用它打开所选
资料。可用兼容 schema 的 core 显式指定数据库做离线核验/恢复，或保留支持此选项的
桌面版本；不保证任意旧 core 都能读取新库。

## Historical evidence

Earlier run details, failures and build-specific acceptance are preserved in the [Markdown archive](archive/README.md) under `docs/PROFILE_DIRECTORY.md`. Those results do not certify the current source. See [current verification](CORE_REFACTOR_PROGRESS.md) for the implementation baseline and remaining platform/scale limits.
