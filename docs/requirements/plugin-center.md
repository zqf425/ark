# GitHub 插件中心

## 当前实现

ark 内置发现、详情、下载和授权安装入口。所有业务应用由用户选择安装。
空工作台从顶栏进入，已有应用时从「应用 → 插件中心」进入，设置中始终保留入口。
「发现插件」和「可更新」按名称、作者、说明、分类和标签筛选。「已安装」保留本地安装、
打开、重载、启停、更新与卸载。目录不再收录的插件仍保留本地副本。
没有来源记录的本地插件与已下架插件统一提示当前目录未收录。

### 发布与更新

固定源为 [zqf425/ark-plugins](https://github.com/zqf425/ark-plugins) 的 main 分支。
[投稿指南](https://github.com/zqf425/ark-plugins/blob/main/CONTRIBUTING.md)与校验脚本随分发仓库维护。
每个 `plugins/<slug>/` 目录代表一个插件，包含 `listing.json`、`plugin.json`、`README.md`、
`package.zip`，并可提供 `CHANGELOG.md`、`icon.png` 和 `screenshots/*.png`。
包内根目录包含清单及其引用的 HTML 和提示文件。发布者负责构建，客户端不执行构建脚本。

PR 由基准分支的校验脚本只读检查。审核合并后，GitHub Actions 扫描插件目录，
校验文件、版本和权限并生成 `catalog.json`。`schema_version` 为 1，
`revision` 为包含插件文件的源提交 SHA，索引发布提交可以晚于该提交。
同一 ID 更新包必须递增版本，目录和 ID 保持稳定。

### 获取与缓存

- 打开页面时先读内存或磁盘缓存。缺失时通过 ark-http 匿名读取 main 下的索引，
  资源读取固定到该索引的 `revision`。优先使用 raw 内容，失败时尝试 GitHub Contents API 的原始内容模式。
  没有 GitHub 令牌、任意仓库 URL 或自定义下载地址输入。
- `<runtime_root>/cache/plugin-center/` 保存索引和以提交与相对路径的摘要命名的资源。
  超过 6 小时先展示缓存并在页面后台刷新一次。手动刷新总是尝试联网。
  离线时仍可查看已有缓存，缺失的资源提示不可用。启动和已安装插件管理不依赖网络。
- 索引上限 2 MiB、1,000 个条目。Markdown 单篇 256 KiB，PNG 单张 2 MiB、单边 4,096 像素，
  每包最多 8 张截图。资源缓存按修改时间清理，目标上限 128 MiB。写盘失败不影响当前下载。
- 展示详情时禁用 Markdown 原始 HTML 和外部自动加载图片。只渲染索引明确列出的 PNG。
  链接按来源提交解析，外部 HTTPS 链接需用户主动打开。

### 安装与下载

1. 由宿主根据 ID 和索引版本定位文件。列表与实际安装报告按插件 ID 合并，停用版本从本地安装清单读取。
   使用 ark 产品版本判断最低版本要求，版本比较与本地升级共用 `Version`。
2. 下载和安装均核对 SHA-256，解包前后检查文件名、链接、保留路径、冲突、CRC 和大小。
   压缩包最多 16 MiB，解压后最多 32 MiB、1,024 个条目。只接收独立应用页包，
   拒绝绑定内置实现、声明钩子、面板或外部安装命令的包。
3. 「下载 ZIP」只导出通过校验的包。离线使用时先解压，再通过本地目录安装。
   「安装」和「升级」检查依赖、版本、实际权限及停用状态，展示来源、提交、摘要和权限差异。
   新增授权需要明确同意，降级另行确认。不会静默替换。
4. 确认时只接受单次票据，直接复核预览的包字节与当前声明，复用[版本切换](plugin-upgrade.md)事务。
   注册失败尝试回滚，保留私有数据。目录安装和在线安装的票据不可混用。

### 管理接口

根路径为 `/v1/runtime/plugin-center`，表内其余路径相对于该根路径，仅对受鉴权的宿主管理端开放，不在插件 SDK 或 MCP 工具目录发布。

| 方法与路径 | 请求及结果 |
| --- | --- |
| `GET /v1/runtime/plugin-center` | 本地状态与目录快照 |
| `POST /refresh` | 刷新索引，失败时可返回 `stale=true` 的已有目录 |
| `GET /{id}` | 按 `revision` 读取插件详情 |
| `GET /{id}/readme`、`GET /{id}/changelog` | 按 `revision` 返回 Markdown 纯文本 |
| `GET /{id}/assets` | 按 `revision` 和已登记的 `path` 返回 PNG |
| `GET /{id}/download` | 按 `revision` 返回 ZIP |
| `POST /{id}/preview` | 提交 `revision`，返回预览与确认票据 |
| `POST /{id}/install` | 提交 `ticket`、`confirm`、`accept_permissions`，返回完整宿主报告 |

## 边界与验收

SHA-256 检测内容与索引不一致。发布者身份和源仓库安全依赖维护者审核与 GitHub 权限。
第三方仓库、签名体系、静默更新和远程执行不在本期。验收应覆盖无缓存首次访问、离线、拒绝授权、
损坏包、版本不符、重放、停用升级、详情资源、浏览器 ZIP 下载与已安装应用打开。
