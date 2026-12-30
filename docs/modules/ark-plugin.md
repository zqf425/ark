# ark-plugin 模块设计

## 职责与边界

`ark-plugin` 负责 manifest 校验、依赖拓扑、宿主签发的插件身份、隔离句柄、注册与撤销。它不承载
具体业务插件的领域逻辑。

## 插件来源与本地装载

宿主支持本地目录安装和[官方插件中心](../requirements/plugin-center.md)安装。每个插件占一个目录
`<plugins_root>/<plugin_id>/plugin.json`：

- `scan` 读取并校验每个文件（`service/directory.rs`），坏文件产生 `plugin_manifest_invalid` 诊断，
  从不阻断启动。
- `service/directory.rs` 的 `DirectoryPlugin` 实现 `Plugin`：它把声明式贡献（`ui.pages`、`ui.panels`、
  `tools`）在 `register` 中落到既有句柄，因此目录插件不能比编译期插件更宽松。
- `ToolAction` 只允许两种宿主提供的动作：`static`（原样返回声明载荷）与受治理的 `http`（一次
  `HttpCapability` 请求）。arkd 不加载目录里的原生代码。页面脚本只在 Web 宿主隔离环境运行。

`service/host.rs` 的 `load_host` 是唯一把目录变成运行中插件集合的地方，顺序固定为
“扫描 → 拓扑规划（`plan_local_load`）→ 逐个 `PluginRegistry::load`”，并在任何插件代码运行前声明
出站名单、失败后立即撤销（fail closed）。

## 工具向模型暴露

插件工具经 `ark-mcp` 的 `McpBus` 发布为 `<plugin_id>.<tool>`；宿主将完整注册经
`PluginTool` 适配，通过 `ToolPublisher` 按插件整体发布。生命周期操作串行，拓扑连带变化也沿用此路径。
卸载时先撤销目录再释放句柄。临时发布故障最多重试一次，冲突直接拒绝。失败撤回候选、记录诊断，
阻止对失败来源的手动重载，重新启用使宿主按当前授权重建，成功后才能再次派发。宿主入口走
`McpBus::dispatch_from_host`：它跳过插件间 `mcp.consume` 门禁（用户不是插件），但保留命名空间、
调用深度、循环与死锁守卫。名称、参数和工具用途归适配器持有，调用时核对注册身份。

工具批量注册是原子的（`ToolRegistry::insert_batch`）：整批先校验再写入，冲突时一条都不留下。
逐条插入会让冲突前已写入的工具留在总线上，而失败的插件拿不到句柄去撤销它们。

## 内置实现绑定（已落地）

目录插件是声明式的，只有 `static` 与受治理的 `http` 两种动作，表达不了需要本地状态的能力。
`service/builtin.rs` 的 `BuiltinPlugins` 是桥：组合根登记本进程编译进来的实现（按插件 id），
目录里出现同 id 的 `plugin.json` 时由该实现提供服务，而不是走声明式装载。

- 目录文件必须与实现的 manifest 完全一致（版本、kind、能力、`requires`、`http`、`mcp`、`hooks`），
  且不得声明 `tools`/`ui`/`provision`；不一致是 `plugin_declaration_mismatch`，安装回滚。
- 实现本身不随插件分发：装入的目录里没有可执行内容，宿主决定哪些 id 有实现。
- 装载期与运行期走同一条规则（`instantiate`），不会出现"启动拒绝、运行时放行"的分叉。

## 诊断与只读报告

`service/host/report.rs` 中的 `PluginHost::host_report` 产出 `ark_contract::PluginHostReport`（已装载插件、`failed`/`skipped`、
启动诊断、拒绝的 `http_denials`），由 `GET /v1/runtime/plugins` 只读暴露，经 `ark_ports::
PluginHostService` 注入 `BaseServices`。组合根不重新解释这些字段。插件诊断是有界环
（`MemoryPluginDiagnostics`，默认 256 条），报告每次克隆的是这个环而不是整段历史。

## Provision 启用流（已落地）

目录插件可声明 `provision` 段（`detect`/`install`/`mcp_server`），把「外部工具 + 外部 MCP server」
接入本运行时；需求设计见 [`docs/requirements/plugin-provisioning.md`](../requirements/plugin-provisioning.md)。
启用流程由宿主执行，插件只贡献声明、不贡献代码：

- `POST /v1/runtime/plugins/{id}/enable` 触发 `service/provision.rs` 的状态机：detect → 同意后
  install → `McpServerService::upsert_for_plugin` 注册 stdio server（工具以 `<server_id>.<tool>` 并入
  `mcp` 工具组）；未安装且未同意停在 `needs_install`，安装或注册失败停在 `failed` —— 均为
  不起用状态。状态持久化在 `<plugins_root>/<plugin_id>/provision-state.json`（临时文件 + rename），
  写失败会写进 `detail` 而不是被吞掉。
- 只有**已启动**的插件才有 provision spec：声明集合随每次生命周期操作从运行中的插件重建
  （`provision_specs`），`enable`/`provision_status` 对未加载的插件直接拒绝。
- 启动不在装载路径上跑 detect：`ProvisionFlow::load` 只读状态文件，组合根在装配后调用
  `PluginHost::revalidate_provision` 逐个复检，二进制消失则降级为 `needs_install`。
- 复检完成后 `enabled_provision_servers` 给出当前有效的插件 id 与服务声明，由注册表在首次连接
  前核对已保存的归属。插件状态文件本身不能授予对同名服务的控制权。
- `service/provision/registrations.rs` 核对启用响应中该服务的连接状态。连接正常且无错误才能
  置为 `enabled`，允许工具数为零。未连接或返回错误时撤销已登记的服务。撤销失败保留待重试
  状态，对外显示 `failed`，阻止旧配置再次启用。
- 卸载、停用、依赖失效或声明变化时，`ProvisionFlow` 通过 `delete_for_plugin` 撤销旧注册并
  重置持久化状态。运行中的声明更新 `sync(Vec<ProvisionSpec>)` 需等待异步撤销并检查返回结果。
  失败保留待撤回信息，重试或重启时重新核对。宿主不自动接管手工配置或来源不明的旧记录。
- 治理：命令必须是裸二进制名（无路径、无 shell、静态参数）；`install.command` 受安装器白名单
  （`npm|pnpm|yarn|brew|cargo`）限制且必须来自用户显式同意；子进程清空环境（只放行一组必要变量）、
  输出封顶、超时杀**进程树**、管道排空有宽限上限；Windows 上按 `.exe/.cmd/.bat` 解析裸名，批处理
  只能经 `cmd.exe` 且参数不得含元字符。`enable` 与 `teardown` 串行，避免重复安装。
  放行变量含 `RUSTUP_HOME`/`CARGO_HOME`/`RUSTUP_TOOLCHAIN`，因为安装器白名单允许 `cargo`，而它是
  按这些变量解析工具链的 rustup 代理（缺失即回落 `%USERPROFILE%\.rustup`，布局不同时 `cargo install`
  以 `missing manifest in toolchain` 失败）；三者是路径不是凭据。
- 组合根仅机械装配：`wiring` 把 `McpServerAdapter` 同时交给 `PluginHost::attach_mcp_servers`；
  `PluginHostService` 的 `provision_status`/`enable` 两个入口。

启用、重检与撤销的单元测试位于 `service/provision/tests.rs`，通过测试替身控制命令结果和 MCP 注册。

## 生命周期

目录装载的失败隔离策略是“剔除 + 诊断 + 继续启动”：`plan_local_load` 把缺依赖、版本不兼容或成环的
插件剔除并记录诊断，健康插件照常装载——一个坏声明不得阻止整个运行时（目录名 == manifest id，
结构上不会出现本地重复 ID；重复 ID 检查属于编译期插件路径）。单个插件 `register` 失败时，
只跳过它及依赖方并记录诊断。`Registration` 的资源必须在 drop 时撤销。

声明与实际注册项不一致、循环依赖、缺失服务、主版本不兼容在调用插件代码**之前**报错（剔除该插件）。

成功的目录操作以 `PluginHost::refresh` 收尾。`service/host/reconcile.rs` 先按磁盘清单选择
候选，再对实际注册成功的集合复用 `plan_local_load` 校验依赖、版本与循环。即使清单有效，
注册或工具发布失败也会让直接和间接依赖方失效。宿主撤回这些插件的工具、页面、面板、
HTTP 出站授权与 MCP 可见性，更新 `LoadReport`，最后按仍在运行的集合核对外部服务。

停用和卸载先写 `.disabled`，再撤销目标和依赖方，随后才等待外部撤销及目录删除。
重载失败时只按实际注册集合撤权，避免重试失败候选。外部撤销失败仍保留已撤销的状态。

`PluginHost` 串行处理目录操作，`service/host/install.rs` 协调安装和卸载。复制、删除和重扫经 `spawn_blocking` 离开运行时 worker。
`service/host/install_copy.rs` 检查源目录与目标位置，限制深度、条目数和字节数，
拒绝链接、特殊文件和宿主保留路径。

### 包切换和数据保留（当前实现）

详见[版本切换](../requirements/plugin-upgrade.md)。`service/host/upgrade` 将同 ID 的候选包暂存于
`.ark-previews/`，按版本比较确定操作，计算权限差异。每个插件只保留最近一次有效预览，
全宿主最多 8 个，票据有效期 10 分钟。确认时核对票据、操作、增权同意、现有与暂存声明、
停用状态和注册条件。运行中和停用的插件都要通过依赖规划。已停用插件切换后仍停用。

宿主保存注册时使用的完整 `DirectoryManifest`，发现运行中的声明与磁盘不符时拒绝更新。
撤销注册时，`FileLease` 等待在途文件操作完成，并阻止旧工具的文件句柄继续读写同 ID 的新目录。

`service/host/package_swap.rs` 在 `.ark-packages/<id>/` 下以目录重命名记录切换阶段。
安装和更新均在候选注册及目录刷新通过后提交。失败时尝试恢复旧目录、注册和工具。
启动扫描前撤回 `pending`，完成 `committed` 清理，并清除遗留预览。恢复依赖目录和记录完整，
不保证断电后的持久性。无法确认归属的包按 ID 隔离，其他插件继续加载。已撤销的页面实例需重新打开。

`.ark-package-files.json` 记录包交付的路径。缺少记录的旧安装只将清单和其中明确声明的页面包、
提示词和 Code 工单指令文件视作包资源。其余文件按私有数据保留，不能按 `ui/`、`prompts/` 或 `skills/` 目录整体丢弃。
私有文件和新包内容冲突时拒绝覆盖。卸载默认将私有文件移入 `retained/`，同 ID 安装时重新合入。
显式清除时还按 `<id>::` 隔离删除宿主配置和 KV，并按凭据所有者精确清理。两种卸载均撤销注册。

## 隔离规则

`PluginIdentity` 只能由宿主构造。配置、KV、文件、凭据、日志、追踪、指标、通知和 HTTP/MCP/UI
句柄均已绑定 `plugin_id`，不暴露 owner 参数，也没有关闭隔离的 manifest 开关。

端口 trait 的 `HttpCapability::request`、`McpCapability::call/expose` 与 `UiCapability::register_*`
都把调用方 id 当参数，因此 `PluginContext` **不交出原始总线**：`http()`/`mcp()` 返回
`ScopedHttp`/`ScopedMcp`（由宿主填入本插件 id，`ScopedMcp` 只看得到自己的工具），UI 只能走
`register_page`/`register_panel`。事件句柄按 `Grant.global_events` 授权，当前没有任何授予路径。

| 服务句柄 | 插件可做什么 | 宿主强制的边界 |
|---|---|---|
| HTTP | 向声明的域名请求 | allowlist、受保护请求头、限流、凭据调用期注入 |
| MCP | 发布/调用声明的工具 | 命名空间、可见性、调用深度和循环检测 |
| UI | 注册页面和面板 | route 冲突、能力门禁、主题和鉴权 |
| config/KV/files | 维护私有配置和状态 | `plugin_id` 命名空间、相对路径（配额为计划，未实现） |
| credentials/log/trace | 请求凭据、记录诊断 | 不返回明文，身份/脱敏字段由宿主注入 |

`FileService` 提供 `remove_relative`/`rename_relative`（默认拒绝，`ScopedFiles` 实现），插件因此
可以原子地发布一个文件；配额与目录枚举仍是计划。

manifest 必须描述稳定 ID、版本、kind、能力、依赖和配置 schema。声明与实际注册项不一致、循环依赖、
缺失服务、主版本不兼容或重复 ID 都应在调用插件代码前报错。

## 计划边界

平台服务的完整发布与外部插件运行时仍是目标态。文档中提及的未来插件目录、市场或 WASM 不得被
当前实现依赖；新增服务前必须先定义端口、授权和失败隔离。

## 已批准计划：事件钩子总线

需求设计见 [`docs/requirements/plugin-hook-bus.md`](../requirements/plugin-hook-bus.md)。
本模块将新增（尚未实施，属已批准计划）：

- **钩子授权**：manifest 新增独立 `hooks` 段（`#[serde(default)]`）与 `hook_abi` 版本声明，逐点
  授权；不扩 `Capability` 枚举。钩子句柄进 `Registration`，Drop 即反注册；句柄即授权
  （`ctx.hooks()` 无授权点则无对应方法）。`hook_abi` 不匹配在扫描/计划阶段剔除，复用
  `plugin_skipped` 诊断。
- **钩子四级**：Observe（可丢 + 水位重放）/ Decide（同步窄改写、硬预算、熔断即撤句柄）/
  Supply（prompt sections、tool catalog filter）。v1 的 Decide/Supply 仅 `ark.builtin.*` 内置
  插件可用；目录插件（声明式）不声明钩子。
- **Observe 投递**：不开放裸 `EventSink`；宿主为每个插件懒启动 per-thread 订阅任务（既有
  `subscribe(thread, since_seq)` 语义），有界、按插件隔离，插件持水位续传。
- **审计**：新增 `HookAuditSink`（照 `HttpDiagnosticSink`/`PluginDiagnosticView` 形状：有界环 +
  wire 视图），记录钩子点、决策、延迟与 diff；`PluginHostReport` 相应扩展可选字段。
- **回合计入与定时**：followup 经 `CompletionInbox` plugin 来源条目（空闲优先，不抢占）；
  `on_tick` 为插件可选生命周期回调。二者与配额、`TurnSource::Plugin` 归因同批落地（P3）。

## 独立应用注册（当前实现）

参见[应用插件与 SDK](../requirements/plugin-apps.md)。/apps/ 页面 ID 必须位于插件自己的命名空间，
路由为单段短名，bundle 必须是目录内相对 HTML 文件。最多 8 页，每页 2 MiB，合计 4 MiB。
agent.actions 最多 16 个，读取包内 Markdown 提示（每份不超过 8128 字节，预留输入预算）并限制工具声明。缺失文件、越界、未知权限、
同名动作或未声明 agent.run 将导致整包注册失败。内置实现不能通过同名声明添加应用授权。
Registration 持有不可变资源快照和撤销信号。停用、重载、版本切换、依赖失效和卸载均通过 Drop 撤权，
新装同名插件不会继承会话。普通工具的静态和固定 HTTP 行为保持不变。

### Code 工单声明（当前实现）

[应用绑定的 Code 工单](../requirements/plugin-code-session.md)使用独占权限 `code.session`。
`domain/code.rs` 要求该权限与顶层 `code` 对象成对出现，只接受一个 `ui_page` 应用页。
不可同时声明其他 SDK 权限、普通 `agent` 动作、面板、工具、HTTP 出站、MCP 调用、钩子或外部安装命令。
因此这类页面没有 `agent.run` 可用的普通动作。普通应用不持有工单快照。

`code` 和 `roles` 必须为对象。`code` 必填四项，附加字段、缺失角色和重复角色均拒绝。`skill` 使用 `skills/<name>/SKILL.md`，
`roles` 的 `spec`、`context`、`design`、`implement`、`review`、`fix` 各自对应
`skills/<name>/agents/<角色名>.md`。`max_fixes` 为 0 至 3 的整数。
`run_directory` 只接受 `.<name>/runs`。名称限 1 至 64 个小写 ASCII 字母、数字、短横线和下划线，
首字符为字母或数字。运行目录另排除 `git`、`ark`、`env` 前缀和 SSH、编辑器等保留配置目录。
清单只声明相对目录，工作区选择和写入授权由工单宿主负责。

注册和预览共用 `service/apps.rs` 的资源校验。所有指令都从包内读取，每份最多 8192 字节，
必须为非空 UTF-8 且不含 NUL。读取失败不发布页面。扫描时保留原始 `plugin.json` 的 SHA-256，
加载时将其与页面 HTML、技能和六份角色正文按固定顺序绑定，文本逐项加长度前缀，
最终生成小写十六进制 SHA-256。摘要绑定实际读到的内容，不能代替来源校验或用户授权。
页面注册持有不可变的 `AppCode`，不向全局技能目录注册，重载和卸载沿用原有撤销机制。

## GitHub 插件中心（当前实现）

`service/host/center.rs` 负责固定来源、索引解析与缓存、版本投影和按登记路径取件。
刷新锁与目录事务锁分离。并发下载限四项，等待网络时已缓存的目录仍可读取。
`center_install.rs` 在宿主管理的暂存目录验证 ZIP，首装与升级都从实际声明计算授权。
`upgrade/preview.rs` 共用 8 张、10 分钟的内存票据，区分本地和仓库来源。
仓库确认重新解包预览字节，检查本地声明和依赖后复用 `apply_package`。
