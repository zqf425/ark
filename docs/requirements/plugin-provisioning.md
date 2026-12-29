# 插件 provision 启用流（agent-desktop 模式）

## 需求与范围

目录插件可以声明一个 `provision` 段，把「外部工具 + 外部 MCP server」作为插件接入。启用流程由
**宿主**执行，插件只贡献声明、不贡献代码：

1. 用户点击「启用插件」。
2. 宿主运行 `detect` 命令检测本机是否已安装该工具。
3. 已安装 → 宿主把 `mcp_server` 声明注册进外部 MCP server 注册表（`McpServerService::upsert_for_plugin`），
   其工具以 `<server_id>.<tool>` 并入 `mcp` 工具组。返回的服务列表中必须存在该 id、
   `enabled` 和 `connected` 均为真且无 `last_error`，才进入 `enabled`。健康的空工具目录有效。
   连接失败时撤回该插件登记的服务并进入 `failed`。
4. 未安装且用户未同意安装 → 状态 `needs_install`，提示用户；插件保持**不起用**。
5. 用户同意安装（`POST enable { "install": true }`）→ 宿主运行 `install` 命令；成功后重新检测并
   注册 MCP；失败 → 状态 `failed`，插件仍不起用。
6. 状态持久化在 `<plugins_root>/<plugin_id>/provision-state.json`（临时文件 + rename 原子发布，
   写失败写进 `detail`）；启动时若持久化为 `enabled`，由组合根在装配后调用
   `PluginHost::revalidate_provision` 复检，二进制消失则降级为 `needs_install`。
   只有插件身份及声明都与持久化注册匹配时才允许重连。装载路径本身不跑 detect。
7. 卸载或停用插件时宿主 `teardown`：撤销它注册的外部 MCP server 并丢弃声明与状态，
   否则已消失的插件会继续留下可调用的工具。

## 注册归属与恢复（当前实现）

* 宿主使用已装载插件的 id 发起注册与撤销，HTTP 请求和目录声明不提供可写的归属字段。
  旧版 `mcp-servers.json` 的 `servers` 项一律保留为手工管理。即使插件状态文件写着
  `enabled`，也不能凭同名、同命令或旧状态认领。用户手工建立的同名配置仍由设置页维护。
* 新增插件登记存入同一版本 1 文档的可选 `plugin_servers` 数组。每项含 `plugin_id` 和
  `entry`，与手工配置一起原子写入。服务 id 在两组中全局唯一。未授权覆盖或删除返回
  `mcp_server_owner_conflict`，保留原配置和连接。插件启用失败沿用原有 `failed` 状态。
  撤销时若发现归属不匹配，仅清理该插件自己的声明和状态。
* 卸载、停用、依赖消失、检测降级以及重载或[更新插件包](plugin-upgrade.md)后声明变化均撤回对应注册。
  更新预览标识外部命令、服务和允许工具的变化，确认更新不代替安装外部工具所需的用户授权。
  卸载即使保留私有数据，也不保留外部服务的启用授权。清除私有数据不卸载外部程序。
  已授权撤销写盘失败时
  暂停该服务，保留可重试的归属。修复写入条件后重试生命周期操作，或重启后在首次发现前
  对照通过复检的声明清理失效注册。启动清理只处理明确归属的插件记录，不创建新记录。
* 不自动迁移旧数据。升级或降级 arkd 运行时前停掉同一数据根的其他进程，成对备份并恢复
  `mcp/mcp-servers.json` 和 `data/plugins/`。旧版不认识 `plugin_servers`，不得与新版混写，
  否则可能丢失插件注册。备份与主文件都按含凭据的文件保护。

## HTTP 面

- `GET /v1/runtime/plugins/{id}/provision` → `PluginProvisionView`
- `POST /v1/runtime/plugins/{id}/enable`，body `PluginEnableRequest { install: bool }` →
  `PluginProvisionView`
- `GET /v1/runtime/plugins` 的 `PluginEntry` 携带可选 `provision` 字段，设置页据此渲染状态与按钮。

## 治理规则（fail closed）

- `detect.command` / `install.command` / `mcp_server.command` 必须是**裸二进制名**（仅
  `[A-Za-z0-9._-]`，无路径、无 shell、无占位符展开）；参数是静态字符串数组。
- `install.command` 额外受安装器白名单限制：`npm | pnpm | yarn | brew | cargo`。安装是唯一可能
  执行任意 setup 代码的步骤，因此被收窄到允许列表，且必须来自用户显式同意（`install: true`）。
- 子进程：清空环境后只放行一组必要变量（`PATH`/`HOME`/`SYSTEMROOT`/`PATHEXT`/`TEMP` 等）、
  无 shell、输出封顶（detail 截断）、超时（detect 10s / install 600s）杀**进程树**、管道排空有
  宽限上限（孙进程继承管道时不会把阻塞池线程挂住）、通过 `tokio::task::spawn_blocking` 执行。
- 裸二进制名由宿主按平台扩展名在 `PATH` 上解析：Windows 上 `npm`/`pnpm`/`yarn` 是 `.cmd`
  批处理，只能经 `cmd.exe /d /c` 运行，且参数不得含任何元字符，否则拒绝。
- `enable` 与 `teardown` 串行执行：重复点击不会把声明的安装命令跑两次。
- 校验在装载期完成（`ProvisionSection::validate`）；失败即 `plugin_manifest_invalid`，
  插件被剔除，不影响其他插件。
- 只有**已启动**的插件才有 provision spec，其声明保持惰性；`enable`/`provision_status` 对未加载
  的插件直接拒绝。
- `mcp_server` 仅支持 stdio 传输（命令 + 参数），`allow_tools` 透传给注册表。

## 状态机

`disabled → (enable) → detect ─┬─ ok → upsert mcp ─→ enabled`
`                             └─ fail ─┬─ 未同意 → needs_install`
`                                     └─ 同意 → install ─┬─ ok → detect → upsert → enabled`
`                                                       └─ fail → failed`

`failed` / `needs_install` 均为「不起用」：插件不注册 MCP、不产生工具。

## 示例：agent-desktop 插件

`<data_dir>/plugins/ark.plugins.agent-desktop/plugin.json`：

```json
{
  "id": "ark.plugins.agent-desktop",
  "version": "1.0.0",
  "kind": "tool",
  "capabilities": ["tool"],
  "provision": {
    "detect": { "command": "agent-desktop", "args": ["status"] },
    "install": { "command": "npm", "args": ["install", "-g", "agent-desktop"] },
    "mcp_server": {
      "id": "agent-desktop",
      "command": "agent-desktop",
      "args": ["mcp"],
      "allow_tools": ["snapshot", "click", "set-value", "screenshot", "type", "key"]
    }
  }
}
```

`mcp_server.id` 即外部 MCP server 注册表条目 id；其启动子命令以 `agent-desktop --help` 实际
输出为准（v1.2.0 起官方自带 MCP 支持）。

## 测试

- `cargo test -p ark-mcp -p ark-plugin --lib ownership` 覆盖手工配置、归属不明的旧条目、同名并发、
  重启复核、依赖失效、撤销失败与恢复。夹具使用临时目录和合成凭据。
- `cargo test -p ark-plugin --lib revoke` 覆盖清理失败后的连带撤权、有效清单发布失败、
  已登记但未连接及重连期间的撤销失败。

- `ark-plugin`：manifest 校验（路径/白名单/空 id 拒绝）、启用流（检测通过直接注册、未同意停在
  `needs_install`、同意后安装再注册、安装失败 `failed`、状态持久化与启动降级、未知插件报错）。
- `ark-server` / `arkd`：路由与装配回归（180 / 99 项测试通过）。
- web：`tsc --noEmit`、settings 相关 vitest、硬约束检查。
