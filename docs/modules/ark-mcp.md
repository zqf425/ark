# ark-mcp 模块设计

## 职责与边界

`ark-mcp` 同时提供外部 MCP 客户端传输、唯一服务端出口和插件间进程内总线。插件注册工具或调用
其它插件只能经 `McpCapability`，不得自建 MCP server 或直连其它插件。

## 核心规则

- 外部 server 配置由组合根以 `<root>/mcp` 构造 registry，持久化文件为
  `<root>/mcp/mcp-servers.json`；该 crate 只把传入目录视为文件宿主，不自行推导全局根。
- 组合根在创建注册表时传入 ark 产品版本。临时探测、正式发现和重连时的
  `initialize.clientInfo.version` 与 HTTP 授权的 User-Agent 使用相同版本。
  该值只保存在客户端上下文中，不写入服务配置，不影响 MCP 协议版本协商。
- 旧 `servers` 数组保留为手工管理的配置。新增插件注册与归属信息一起写入同文件的可选
  `plugin_servers` 数组。归属检查、冲突检查、磁盘快照复核和原子替换在同一注册表锁内完成。
  插件无权接管同名手工配置、继承其环境变量或请求头、修改其他插件配置。手工增删同样不能
  覆盖已归属插件的配置。损坏、版本不支持、条目不完整或外部改动导致磁盘与内存不一致时拒绝覆盖。
- 持久化的插件注册重启后先处于待核对状态，不能探测或连接。`reconcile_plugin_servers`
  在首次发现前只保留与有效声明的归属和配置均一致的记录。失效项仅按既有归属撤销。
  生命周期、失败恢复与回退边界见[插件启用流程](../requirements/plugin-provisioning.md)。
- 工具名为 `<plugin_id>.<tool>`；重复注册失败，目录是能力自描述的单一来源。
- 外部服务启动时按配置发现，保存后只重新发现该服务。删除、替换先撤回旧来源。
  每次发现持有独立标识，异步握手完成后仅当标识仍匹配，才提交会话并发布到父子共享动态组。
  失败在该服务上记录，不能移除无关来源。重名返回冲突，过时的成功或失败结果均不得覆盖新配置。
  `test` 只做探测：已有 live session 时复用该连接列出工具；否则建立临时会话，返回后关闭，不写入
  `runtime.session`，也不替换已注册 adapter 持有的旧 session。复用 live session 时，先等
  `gate`（上限 15s，忙则报 busy），拿到锁后在同一次持锁内完成 reopen 与 `tools/list`（再单独 15s），
  避免放锁后再抢锁的缝隙。工具调用超时或传输断开（`mcp_transport_closed`）会关闭并标记 session
  degraded；远端业务错误（`mcp_remote_error`）不降级。stdio 把未读完的半行留在 transport 上，
  下次请求先重连再握手。重连期间 session 保持 degraded，候选 transport 仅在收到成功的
  `initialize` 响应且 `notifications/initialized` 发送成功后才替换共享连接并清除降级标记。
  握手失败关闭候选连接，超时或取消时由清理守卫异步关闭候选连接。后续探测或工具调用重新握手。
- cross-plugin 调用必须由 caller 的 `mcp.consume` 显式声明；调用链携带 trace，限制深度为 3，
  并拒绝循环和等待图死锁。
- `service/host_tool.rs` 的 `PluginTool` 是模型侧适配器：它把总线已发布的 `<plugin_id>.<tool>` 变成
  agent loop 可见的 `Tool`，自身不重复任何规则。构造期用 `validate_plugin_id` 与 `ensure_local` 拒绝
  非法或自带命名空间的名称，使坏 manifest 在加载期失败，而不是等模型第一次调用才暴露；非对象 schema
  归一为 `{"type":"object","properties":{}}`。动态适配器持有不可变名称、参数和独立说明，随实例回收。
  插件适配器记录原 exposure，在总线取处理器时核对注册身份，不能借旧调用进入同名新实现。
- 宿主入口不是插件：agent loop 代表用户调用插件工具，没有 `mcp.consume` 可声明，因此走
  `McpBus::dispatch_from_host` 而非插件间 `dispatch`。该入口只跳过 consume 授权，`caller` 记为
  `HOST_CALLER = "host.runtime"`（合法插件 id 不可能取该值，无法冒充，仅用于让 trace 显示调用从何处
  进入总线）；工具必须已注册，命名空间、深度与循环守卫照旧。宿主不是等待图上的插件节点，所以这个
  入口不登记等待边；嵌套的 plugin→plugin 调用仍按 `dispatch` 登记并检测死锁。把工具发布给模型因此
  不会扩大插件彼此的可达范围。
- stdio 与 streamable HTTP 是已实现的 transport adapter；领域服务不因协议不同而复制实现。SSE
  仅在契约中保留类型（`McpTransportKind::Sse` 与 `SseTransport` skeleton）：服务端在建立会话前
  以 validation 错误（detail `mcp_sse_unsupported`）拒绝并提示改用 `streamable_http`，SSE 客户端
  协议实现待独立需求设计，不得宣称已交付。
- 外部写/敏感调用须执行 scope、grant 和宿主审批，调用方传入的 `confirm` 不能自证。
- stdio transport 的服务器是进程树：spawn 前 `ark_common::process::isolate` 把它设为进程组组长，
  spawn 后立即 `ProcessTree::adopt`，并与 `Child` 一起收在同一个 `ManagedChild` 里。`close()` 先发组
  信号再 `wait` 回收，组已退出时回退 `start_kill`；没调用 `close()` 就 drop（发现失败、会话取消）同样
  由该句柄的 drop 杀组。否则 `npx`/语言运行时拉起的真实 server 会活着并继续持有继承的 stdout 管道，
  让读侧永远等不到 EOF。回收后必须 `disarm`，避免对已复用的 pid 发信号。

## 专用工具授权（当前实现）

`McpServerRegistry::dedicated_tool` 核验服务由用户手工登记、已启用且 `allow_tools` 仅有指定
远端工具，返回已发布适配器的弱引用。检查和读取在同一注册表锁中完成。插件声明的外部工具、
同名本地工具和未明确限制的 MCP 服务均不授予访问权。未登记返回空，已登记但不符合条件或不可用
则报错，避免将原本交给特定服务的检索词改送公共服务。删除或替换后旧任务不能调用新适配器。

## 双向适配

客户端方向的 stdio 与 streamable HTTP transport 统一由 registry 管理连接、重连和关闭；SSE 选择
在建连前即被拒绝（见上）。HTTP 传输
复用 `ark-http`，不能另建客户端。服务端方向只做 JSON-RPC、鉴权和作用域适配；应用能力的领域实现
必须与 HTTP handler 共用 service/port，而不是再直接访问 store。

内部 agent 调用本应用能力时走进程内 adapter，不经 JSON-RPC 回环；外部客户端才经 MCP transport。
stdio server 必须独立子进程，避免与主服务争用标准输入输出；远程 HTTP 默认仅 loopback，并要求
运行时 token 和显式远程配置。

MCP 设置的安全 read view 可返回 transport、command/url、args、allow-tools 和 env/header 是否已配置，
但绝不返回 env/header 值。全量 upsert 编辑中空 env/header 表示保留既有 secret；显式删除必须以后续
字段级 patch 表达，不能借空表单猜测。

## 错误与验证

区分深度超限、调用环、等待图死锁、未声明消费、重复工具名和 grant 拒绝，便于调用方恢复。测试至少
覆盖三种 transport、catalog 同源、跨插件授权、敏感审批、递归拒绝和 handler/HTTP 行为一致性。
`host_tool.rs` 另有单元测试固定宿主入口语义：名称取自总线命名空间、缺 schema 仍得到对象 schema、
宿主调用无需可见性声明即可到达插件、插件卸载后总线错误降级为工具错误而不是 harness 失败。
`stdio.rs` 的进程树回归（Unix）真实派生子进程并由假 server 报告其 pid：`close()` 后必须退出，
直接 drop transport 也必须退出。Windows 的 `taskkill /T /F` 分支只有编译覆盖，需在 Windows 上单独验证。

## 当前状态

总线、传输和命名空间已是当前模块职责。外部工具对 ark 原子能力的发现与调用以描述式
`GET /v1/mcp-info`（[mcp-server-surface 需求](../requirements/mcp-server-surface.md)，实现在
`ark-server`）交付；本 crate 的 MCP JSON-RPC 协议服务端（stdio 子进程或 streamable-HTTP 握手）
与全套 grant UI 仍属计划，不能因早期方案存在而宣称已交付。
