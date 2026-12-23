# 阅读布局比较工具

Recorded measurements below belong to their named September 2026 builds. Reproduction instructions remain useful; current acceptance is tracked in [verification](CORE_REFACTOR_PROGRESS.md).

本页描述独立工程比较工具。三种合成布局用于探索取舍，不代表用户选定的生产视觉基线或平台验收。

## 打开与操作

```sh
npm --prefix desktop run dev
```

访问 `http://127.0.0.1:1420/preview/workspace.html`；链接参数 `?layout=split`、
`?layout=focus`、`?layout=stack` 可直接查看单个样张。现有 `/preview/` 组件页继续保留。

上方可选择并排/单独查看、宽高、浅深主题。并排容器可以横向滚动；每个样张保持
选定的实际 CSS 尺寸，不缩图。小屏可把样张宽度设为 720 或 360。这里改变的是
CSS 尺寸，**不代表 Windows DPI、OS 文字缩放或原生 WebView 缩放验证**。

每个样张可以搜索（例如 `联调 API`）、清空、打开、标记已读、返回列表、改变密度
和独立重置。`j/k` 在列表移动焦点，Enter 原生打开，`/` 聚焦搜索，Esc 返回原邮件
或清空搜索。打开不自动 Seen；离线已读意图显示等待提交，不模拟服务器确认。
每张样张和独立截图均保留「合成、仅内存、重置/刷新即丢失、不实际连接或提交」
说明。pending 附近另有模拟限定；其下共享状态文字是 controller 原输出，不表示
本工具会持久保存或在重连时提交。

## 三种工程试验

| 样张 | 信息组织与尺度 | 收益及取舍 |
| --- | --- | --- |
| A · 并栏工作台 | 360px 列表与正文并排；两行列表最小高度标准 64px/紧凑 52px；正文 15px、行高 1.8、标题 22px | 连续处理时始终保留列表位置；阅读宽度受分栏限制。 |
| B · 专注阅读 | 列表/正文整面切换；同样的列表密度；正文 16px、行高 1.9、标题 26px | 长信有更完整空间，返回列表多一步；不把阅读后的返回成本隐藏起来。 |
| C · 上下工作台 | 上方列表约 38% 可用高度，宽窗单行最小高度标准 44px/紧凑 40px；正文 15px、行高 1.8、标题 22px | 宽窗扫描长主题方便；列表与正文争用垂直空间，同时可见列表行较少。 |

三者小于 620px 的样张宽度都采用列表/阅读切换。邮件长字段在列表截断、打开后
完整呈现；正文自然换行。沿用唯一 `design-tokens.css` 的字体和暖绿双主题，没有
复制上游组件或为预览建立第二套生产主题。布局试验依据
[设计研究](DESIGN_REFERENCES.md)中的密度/正文尺度分离和窄窗取舍，不代表美学裁决。
断点以样张卡片的宽度计，不以扣除 2px 边框后的内部宽度计。实测标准密度下 A/B
行高 64px，C 宽窗 44px、360px 窄窗 58px；这些是本组输入的测量，不是任意内容
的恒定行高。三种尺寸下的完整行数/正文可见面积见调整证据。C 的 720×500 首屏
正文可见高度为 0，需滚动；保留此取舍供后续设计比较，不据此声称达到日用水平。

## 数据与生命周期边界

每次挂载调用独立 `createWorkspacePreview`，其内部组合实际 `createMailController`
和 `createPageLifecycle`。合成消息、操作、事件与命令序号各自独立；共用的只有
不可变样本文字。重置销毁该实例后重建，不影响其它样张；pagehide 卸载全部根。
比较页拥有并撤销其事件监听，销毁后点击旧重置按钮也不会复活根。测试专用工厂
可以延迟合成端口的回包，已接受的内存操作不因销毁而回滚；旧回包不得继续发布、
记录新事件或移焦。正式预览入口不传延迟工厂，生产代码也没有测试钩子。

合成端口不导入 Tauri、不访问网络、系统凭据、数据库、真实 profile 或浏览器
持久存储。事件仅在实例内计数；未接入 shown 观察器，不能将计数或截图当作真实
使用/事件采集证据。Seen 只保留内存 pending；没有服务器、远端成功或断线重连。
搜索解读生产 controller 产生的引号词项后做大小写无关的子串匹配，不模拟 SQLite
FTS 的分词、排序、性能；正文未缓存的样例不会触发下载。没有优先级、发送或归档入口。

新渲染器只在预览入口使用，不属于生产单根迁移。生产 `index.html`、三根接线、
controller、宿主、协议、schema、CSP、权限与依赖锁未改。构建模块审计明确拒绝
`workspace-preview` 出现在生产包，且只允许生产 index.html。

## 验证与后续

```sh
npm --prefix desktop test
npm --prefix desktop run build
(cd desktop && node scripts/check-build.mjs /tmp/heed-production-modules.json)
python3 scripts/run-component-preview.py --scenario workspace-preview /tmp/heed-layout-check
```

八个预览 Node 测试用真实 controller 验证隔离、销毁、搜索、待提交、离线未缓存
与空正文，含六个明确进入在途后的晚成功/失败。WebKit 额外覆盖实际 mount/reset/
pagehide 的 12 个在途场景；三布局、1100×760/720×500/360×500、双主题、列表/
阅读共 36 个状态，619/620 的 12 个断点状态及 24 个双主题长内容检查。502 个
颜色观测含双主题文字/焦点，最低文字 5.74:1、焦点 6.55:1；选择有「阅读中」文字，
未读有点形状和字重，焦点有独立轮廓。组合输入是受控 DOM 事件检查。
原始交付见[历史证据](evidence/ui-layout-comparison/2026-09-30/README.md)，本次修正
与实际命令、输入、截图见[调整证据](evidence/ui-layout-adjustment/2026-09-30/README.md)。未声称全部无障碍、
OS IME、Windows 或完整生产事件契约在新布局上通过。

后续方向可参考[产品上下文](UI_BLIND_DESIGN_BRIEF.md)，接入比较工具并收集布局反馈。生产设置/维护窗口迁移和平台验收属于独立工作。

原 `/preview/` 是 Button/Input/Badge/Separator 的组件基础与交互示例，不是完整
邮件工作台。新的 renderer 只在独立预览使用，没有迁移生产三根。回退可删除
`desktop/preview/workspace.html`、三个 `workspace-preview*` 源文件、专门 Node/DOM
测试和 Python 场景/检查模块，并撤销运行器场景映射；不改真实 profile、事件或
outbox。用户选定视觉基线后，在对应迁移计划中安排旧试验退休或仅保留选定方向
作为开发样例，不维持第二套产品实现。
