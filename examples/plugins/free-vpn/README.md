# 免费节点助手

可单独构建和安装的 ark 应用插件。页面通过宿主的 `window.ark` 调用一次检索任务，
在插件页面内完成订阅解析、筛选和导出。无需在 arkd 或 Web 注册本插件的名称。

## 从插件中心安装

1. 打开 **设置 → 插件中心 → 发现插件**，搜索“免费节点助手”。核对插件 ID `ark.plugins.free-vpn` 和
   [发布目录](https://github.com/zqf425/ark-plugins/tree/main/plugins/free-vpn)。详情页的 **权限** 页签列出来源提交和安装包 SHA-256。
2. 点击 **安装**，检查页面、Agent 任务、搜索和来源读取、本机存储、文件导出与剪贴板权限，确认后从 **应用** 菜单打开。
3. 有新版时，在 **插件中心 → 可更新** 查看变更并确认升级。已停用的插件更新后仍保持停用。

在线安装无需 Node.js。要转移至离线设备，可从详情页 **下载 ZIP**，核对摘要后解压，
在目标设备选择 **从本地安装**，指定直接包含 `plugin.json` 的目录。搜索和读取订阅仍需要网络。

## 从源码构建与本地安装

使用 Node.js 22 或更新版本，在本目录运行以下命令。

```powershell
npm ci --ignore-scripts
npm run build
(Resolve-Path ./dist).Path
```

在 **设置 → 插件中心 → 从本地安装** 中，将上一步的 **dist 绝对路径** 填入安装框。
安装时宿主复制目录。重新构建后，在插件卡片点 **升级**，选择新的 `dist/` 目录，检查版本和权限后确认。
同一版本可直接重装。开发自己的页面时，可参考[插件开发手册](../README.md)。
仅需分发 `dist/` 中的三个文件，保持相对路径结构。

- `plugin.json` 声明页面、权限和检索动作。
- `prompts/discover.md` 指定公开来源的筛选要求。
- `ui/index.html` 包含界面、脚本、样式和 YAML 库许可。仅在宿主的隔离环境中运行。

维护者发布新版时，请同步更新清单、npm 包和锁文件中的版本号，运行 `npm test`，再按
[投稿与发布指南](https://github.com/zqf425/ark-plugins/blob/main/CONTRIBUTING.md) 从 `dist/` 打包并校验。
截图和说明放在分发仓库的插件目录，发布前移除真实订阅、节点凭据和本机路径。

同级目录 [news](../news/) 展示只申请 `agent.run` 的最小应用。它无需构建，可以直接安装该目录。

## 使用与数据边界

1. 选择搜索地区和时间范围，点击“获取免费 VPN 节点”，按宿主提示确认。地区和日期作为搜索条件，
   无法保证结果实际所在地区、发布时间或可用性。如果搜索无结果，可补充有权使用的公开 HTTPS 订阅。
   “仅解析此来源”会跳过检索。不要填写私人订阅、令牌或账号。
2. 在“来源”查看各域名的结果，在“节点”筛选协议、地区、服务器或来源。全选作用于全部匹配页，
   导出只使用当前筛选中勾选的节点。取消会请求停止当前 Agent 任务、停止排队、中止在途读取并撤回来源引用。
3. 使用 Hiddify 时，选择“复制链接”后在客户端从剪贴板添加，或保存 TXT，复制其中的逐行链接导入。
   参见 [Hiddify 的链接导入说明](https://hiddify.com/app/How-to-use-Hiddify-app/)。
   对于使用 [Mihomo](https://wiki.metacubex.one/en/config/proxies/) 的客户端，导入本地 YAML 后在
   `Node` 组选择节点。生成文件只包含重建的代理字段、选择组和基础匹配规则。
4. “历史”使用宿主提供的插件私有存储，最多保留 10 次时间和数量摘要，可手动清空。
   节点和原始来源内容仅用于当前页面处理。导出和复制会包含连接凭据，请保护文件和剪贴板。

未填写补充地址时，宿主的运行确认框会列出一个备用地址。搜索任务失败或搜索完成后没有匹配的节点时，插件会尝试读取
[发布者提供的公开订阅](https://github.com/firefoxmmx2/v2rayshare_subcription)。
页面会说明使用备用订阅的原因。若已填写补充地址，搜索失败后只处理该地址。拒绝运行或取消搜索时停止获取。
它可能过期，不能保证符合所选发布时间和地区。页面只通过宿主读取检索来源引用或经确认的公开地址。模型文本中的链接不会被直接当作来源。
插件不连接代理、不测速、不修改系统设置。公共节点可能记录流量，请勿用于敏感业务。

## 格式范围

支持逐行链接、整段 Base64 链接列表和带 `proxies` 数组的 Clash YAML。
每份输入上限 2 MiB，YAML 另限 512 Ki 字符。单来源最多检查前 1,200 条，
跨来源按连接参数去重，保留前 600 个不同节点。无法解析的记录会跳过，空结果无法导出。

| 协议 | 接受的子集 |
| --- | --- |
| Shadowsocks | AES-128-GCM、AES-256-GCM、ChaCha20-IETF-Poly1305 |
| Trojan | 默认 TLS，TCP 或 WebSocket |
| VLESS | 显式 TLS，TCP 或 WebSocket |
| VMess | 显式 TLS，TCP 或 WebSocket，alterId 为 0 |

只接受符合检查的 IPv4 字面量和 ASCII 域名。排除私网、回环、保留地址和常见本地后缀，
不对节点域名做 DNS 查询，无法保证客户端后续解析的地址。跳过证书校验、未知传输方式、
未支持字段、重复 YAML 键、标签和别名等会被拒绝。来源标签只用于推测地区。
外来控制器、脚本、DNS 和分流规则不会写入导出文件。

## 离线验证

```powershell
npm test
$env:MIHOMO_BIN = 'C:\tools\mihomo.exe'
npm run test:mihomo
$env:HIDDIFY_BIN = 'C:\tools\HiddifyCore.exe'
npm run test:hiddify
```

`npm test` 使用合成数据验证消费 SDK、来源失败和取消、格式往返、安全过滤及两个示例包的自包含性。
`test:mihomo` 调用本机 Mihomo 的 `-t` 模式静态检查四种协议的样例 YAML，临时目录在检查后删除。
可用环境变量指定可执行文件，也使用系统 PATH 查找 mihomo 和 hiddify-core。
测试不连接真实节点。Hiddify 侧通过 [Core CLI](https://hiddify.com/core/cli/) 的 parse 命令读取 TXT 和 YAML，检查解析后的协议及数量。
