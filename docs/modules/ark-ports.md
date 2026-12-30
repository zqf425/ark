# ark-ports 模块设计

## 职责与边界

`ark-ports` 定义核心依赖的抽象边界，依赖仅限 `ark-common` 与 `ark-contract`。这里的 trait
不执行 I/O；具体实现只能由基础能力 crate 或 `arkd` 组合根注入。

端口按领域分组：模型、工具与沙箱、会话存储和事件、子代理、后端集成、HTTP/MCP/UI 总线、
平台服务及工作区/provider/skill 基础服务。

`ProviderService::speech_provider()` 读取桌面听写专用的 `Result<Option<SpeechProvider>>`，
`set_default_speech_model(Option<SpeechModelSelection>)` 保存或清除语音模型引用并返回脱敏的 `Result<ProviderListResponse>`。
含密钥的完整对象只用于桌面宿主的配置请求，模型列表、端点解析和模型目录端口不返回它。

`AttachmentStore` 是附件字节与元数据的专用边界：上传端在交给实现前解码 transport Base64，读取端
只能通过服务端生成的 `AttachmentId` 取得元数据或原始字节。端口不接受路径，因此 HTTP 或 agent
层不能借此访问任意本地文件。存储只拥有字节与元数据，不拥有线程：所以 `diagnostics` 的已关联集合
由调用方（能读事件日志的边界层）传入，`orphan_count` 只统计不在该集合内、且超过孤儿阈值的条目。

`ScheduleStore` 是定时任务文档的持久化边界，同步而非异步：整个 `schedules.json` 在一次进程内锁的
临界区里读取或重写，没有可 await 的对象。它只做持久化——id 补全（`sch_<uuid>`）、重复 id 的
`conflict`、缺失 id 的 `not_found`；节奏修复、`next_run_at` 重算和 100 条任务上限都在
`ark-schedule`，由组合根在调用存储之前完成。存储若擅自改写任务，返回给客户端的文档就会与刚写入的
不一致。`update` 是运行记账与编辑的唯一读改写路径：历史追加、`last_run` 镜像及 cadence 重算必须在同一
任务变更内完成，拆成 `get`/`replace` 两次调用就会与 UI 更新交错。

`ImStore` 是 IM 渠道文档（`im.json`）的持久化边界，与 `ScheduleStore` 同为同步端口：整个
文档一次进程内锁临界区读写，锁内不做网络 IO。它持有渠道记录（`ImChannelRecord { channel,
cursor }`）、chat→thread 绑定，以及端口自有的 `InboundMessage`、`ImInboxId`、
`ImInboxEntry`；这些落盘类型同 `ThreadMeta` 先例，不进 ts_export。`delete_channel` 必须在
同一临界区级联删除其绑定，孤儿绑定会把下一条入站消息路由进幽灵线程;inbox 记录则必须
保留,以便渠道缺失时告警并在恢复后重放。

durable inbox 的方法契约: `persist_inbound_batch` 对整批消息做一次原子 rewrite,失败时
不得部分可见;`queue_inbound` 在同一次 rewrite 中标记 `queued=true`、推进 cursor 并保留
记录;`ack_inbound` 只在处理终态删除;`discard_inbound` 只用于过滤/命令/新消息队列满等
确定无需剩余工作的终端路径。`ImInboxEntry.cursor_version` 是存储分配的批次顺序，
提交时只允许不旧于该渠道已应用版本的 cursor 生效，防止乱序提交回退游标；该版本是
端口内部落盘簿记，不进 wire。`list_inbox` 按插入顺序返回 pending 与 queued 记录,
`advance_channel_cursor` 只用于没有可归一化消息的空批次。凭证校验、渠道上限与合并语义
在 `ark-im` 与 server 编排层,存储只做持久化与原子状态转换。

## 硬约束

- `ark-agent` 只能依赖到本 crate，不得引用 `ark-store`、`ark-llm`、`ark-tool` 等实现。
- `BackendProvider` 只表达用例、版本、执行、制品和结果等领域概念；不得引入具体平台字段。
- `SessionStore::subscribe` 返回的 `SubscribeTicket` 必须保证 backlog、水位和 live 通道来自同一序列化临界区。
  `EventSink::subscribe` 返回的 `Subscription` 三字段语义完全相同；存储实现把它委托给同一临界区，
  它是发布侧（`EventSink`）自带的订阅缝，当前 SSE 边界统一走 `SessionStore::subscribe`。两条边界的
  语义必须保持一致，任何水位/backlog 语义变更必须同时评估两者。
- `SessionStore::read_item_snapshot(thread, kinds)` 返回 `ItemSnapshot`，其中 `items`、按种类选择的
  `replay.events` 和 `replay.watermark` 必须来自同一条 writer 命令。空日志水位为 0，读取失败返回错误。
  `read_items` 留给不建立订阅游标的消费者。需要增量和水位的调用方使用
  `replay_with_watermark(thread, since_seq)` 返回的 `ProjectionReplay`，区间为 `(since_seq, watermark]`。
  禁止分开读数据与 `highest_seq` 再拼接，端口不提供此类默认实现。
- `SessionStore::replay_child_completion_events` 只返回 `child_completed` 与
  `child_completion_acknowledged`，供收件箱投影使用；不得为此克隆完整转录事件历史。
- `SessionStore::replay_auto_delivery_events` 为自动续跑返回按 seq 排序的完成、确认与回合启动事件。
- `ChildRunRecord.notify_parent` 是端口持久化字段，不是 wire 类型：后台派发与 HTTP resume 为 `true`，
  同步前台派发为 `false`，旧记录缺失时默认 `true`。它决定终态能否进入父 completion inbox，不能只放在
  进程内 `PreparedChild` 上，否则 hydrate 会把已同步返回的结果再次补投给父会话。
- `SessionStore::replay_interaction_events` 只返回 turn 起止与 approval/user-input 生命周期，供回合恢复和
  终态检查使用。详情由条目快照提供交互事件，是否可操作还须核对进程内 `InteractiveGates` 的存活登记。
- `SessionStore::replay_attachment_events` 只返回 `attachment_associated`，供回合起点授权与删除守卫
  独立核验。详情在条目快照内选取同类事件，关联不进第二张表。
- `SessionStore::rewind_thread` 是物理截断边界：实现必须在同一 writer 序列化点删去目标及之后的权威事件、
  重建投影并发出可使 SSE 客户端失效旧状态的持久化通知；实现还必须拒绝有未终结持久化回合的线程，且
  `rewind_record` 的幂等标记不得随普通事件压缩丢失。
- `ScheduleStore` 不得归一化或补算任务：`next_run_at`、节奏回退与任务数上限属于 `ark-schedule`。
  实现只需保证文档级原子写与串行读改写；跨 `list` 与 `insert` 的上限检查窗口由单用户桌面运行时
  接受，结构化拒绝仍由 `ark-schedule::ensure_capacity` 给出。
- 插件只能经 `HttpCapability`、`McpCapability` 和 `UiCapability` 与基础设施或其它插件交互。
- `McpServerService` 的 upsert/delete 是异步边界：实现可以在返回前发现远程工具并原子刷新运行时 catalog，
  但不得在 registry 锁持有期间 await。
  手工设置使用 `upsert`、`delete`。宿主为插件注册或撤销服务仅使用 `upsert_for_plugin`、
  `delete_for_plugin`，由宿主传入插件 id。未实现归属校验的适配器默认拒绝这两个操作，
  禁止退回手工设置入口。归属元数据仅用于内部持久化，不从 HTTP 请求读取。
- `FolderDialogService`（`base.rs`）是原生文件夹选择框的阻塞端口：实现负责在平台 UI 线程上渲染对话框，
  HTTP 边界负责 `spawn_blocking`。`None` 只表示"用户取消"，端口不返回错误；workspace 合法性校验仍归
  `WorkspaceService`。headless/远程构建不注入该端口，路由必须回答 `runtime_unavailable` 而不是在无人
  可见的机器上弹窗。
- `LogDirectoryOpener`（`base.rs`）是打开宿主日志目录的阻塞端口：`open_log_dir` 确保目录存在并在系统文件
  管理器中打开它，返回实际目录路径或 `ArkError`。HTTP 边界负责 `spawn_blocking`；目录由组合根从
  `RuntimePaths.log` 注入，`ark-server` 不得自行拼接目录。未注入该端口时路由返回 `runtime_unavailable`。
- `MemoryService` 管理用户明确维护的跨会话长期偏好/事实。未注入的构建必须让 HTTP 层返回结构化
  `runtime_unavailable`，不得返回伪造的空成功结果。
- `PluginHostService`（`base.rs`）由组合根经 `BaseServices::plugins` 注入。`report` 查询宿主报告，
  `install`、`reload`、`activate`、`deactivate` 操作[目录插件](../requirements/plugin-installation.md)。
  `preview_upgrade` 接收插件 ID 和目录，返回 `PluginUpgradePreview`。`upgrade` 只接受 ID 和
  已确认的 `PluginUpgradeRequest`。`uninstall_with_options` 使用 `PluginUninstallOptions`，
  兼容入口 `uninstall` 默认保留私有数据。以上变更操作均返回完整 `PluginHostReport`。
  `provision_status` 和 `enable` 单独管理插件声明的[外部工具](../requirements/plugin-provisioning.md)。
  `ark-server` 只通过端口转发。未注入服务时 HTTP 返回 `runtime_unavailable`，已装配但无插件时返回空列表。
  报告中的贡献项从所属总线读取。
- `TitleModel` 已删除：会话标题改为首轮启动时从首条消息开头截断（策略归 `ark-server`，见
  [ark-server](ark-server.md)），不再有辅助模型调用端口。
- `latest_child_runs`（`store.rs`）是纯函数折叠，不是端口方法：`children/runs.jsonl` 是追加日志，一个 child
  合法拥有多行（`queued`/`running`/终态，以及每次 `resume` 追加的一行），因此 `list_child_runs` 的结果是
  **一行 = 一次状态转换**，而不是一个 child。任何计数或列表投影必须先经该函数折叠：保留每个 id 最后
  看到的那行（日志有序，即最新状态），并按首次出现顺序输出，避免刷新间列表跳动。直接把原始行映射成
  列表会把同一个 child id 重复多份。
- 子代理控制原语 `CancelToken`（`tokio::sync::watch`，首次取消原因获胜）与有界 `SteerQueue` 是本 crate
  的具体类型（`exec.rs`），不是 trait：runtime 侧 abort/steer 与 reactor 侧 await/drain 必须是同一个
  对象，trait 化会迫使执行器在两个包装对象之间做桥接复制。队列条目是 `SteerEntry { text,
  attachment_ids }`（文本与附件 id 同条目进出，空 id 列表即纯文本 steer），`ark-agent` 根 re-export 它们，
  `ark-delegation` 直接使用，后者不得为此依赖 `ark-agent`。同文件的 `NoticeQueue` / `NoticeEntry`
  是父回合内注入后台子代理结果的对应原语：条目是 `{ text, notification_ids }`，与 `SteerQueue`
  一样有界并在轮次边界 drain/restore，但文本作为系统上下文而非用户消息进入请求；`notification_ids`
  随条目一起流转，只有模型真正消费该轮后由组合根确认。`restore` 必须把已接受条目全部放回，
  允许暂时超过容量，禁止在队满时静默丢弃 202 已接受的纠偏或已 drain 的通知。`push` 对多 ID
  条目只注入尚未 `seen` 的通知。`mark_seen` 记录该回合种子已携带的通知，
  并与入队按相同顺序锁定队列和 ID 集合，移除启动期间已排队且被种子完整覆盖的条目。
- `SubagentRequest.parent_turn_id` 表示本次执行的取消范围。模型委派沿用发起回合，
  HTTP 手动续跑单独分配控制 ID，不覆盖持久记录的原始父回合。
- `SubagentRegistry::abort_turn_children` 按父线程、父回合取消当前执行。复用 child ID 的实现必须
  按执行句柄识别所属回合，防止查询和取消之间续跑替换了句柄。

## IM 存储类型（当前实现）

`ImChannel` 与 `ImChannelRecord` 同处 IM 存储端口，旧 JSON 形状和默认值不变。
对外仅使用契约的请求和脱敏视图，生成目录不导出内部记录。

## 工具描述（当前实现）

工具名称、用途与参数借用自工具实例。动态适配器无需提供进程级静态引用。
独立用途说明可缺省，工具注册表负责统一生成模型可见的函数描述。
`ToolPublisher` 仅供宿主按来源同步发布、撤回动态工具。网络发现应在调用之前完成。
`ToolRegistryPort::snapshot` 返回包含版本、名称、函数描述和并发信息的同一次读取。

## 待审计划：缓存与工具输出边界

见 [token 消耗优化需求](../requirements/token-optimization.md)。语义化 cache hint 与 tool-role message
上的 output item reference 尚未实现。线程作用域的 `ToolOutputReader` 已实现（`tool.rs`）：
`read_tool_output(thread_id, item_id, offset_bytes, max_bytes)` 返回 `ToolOutputRange`（item id、完整
字节数、实际范围、`next_offset`、`truncated`），只接受 UTF-8 字节范围，不暴露文件路径；线程归属由
`ToolContext` 提供。具体 provider 映射在 `ark-llm`，持久化读取在 `ark-store`，组合根只注入 reader。

## 变更规则

新增或破坏端口前，先评估它是已有端口的扩展还是新稳定边界；破坏性变更必须同步更新实现 crate、
组合根、契约生成物和受影响模块设计。

## 子任务通知与日志查询（当前实现）

EventSink::publish_child 带父回合标识，支持回退的持久宿主在同一写者内判断是否已失效并追加事件，失效返回 false。SessionStore::latest_child_run 按父会话与子任务读取最新权威行，默认由完整日志逆序查找。

## 当前实现 · 回合输入边界

ProviderService::endpoint_available 仅返回端点可用性。模型连接参数和凭据留在 provider 与调用模型的组合根之间。

## 应用页面（当前实现）

PluginHostService 通过 app_page 提供已注册的 AppPage、AppAction 和撤销信号，缺少实现时不返回页面。
read_public_source 由宿主代用户读取已经授权的公开资源，返回正文和最终地址，默认拒绝。最终地址仅供解析相对链接。调用方须依据页面注册取得身份。

### Code 工单快照（当前实现）

`AppPage.code: Option<Arc<AppCode>>` 承载[应用绑定的 Code 工单](../requirements/plugin-code-session.md)
所需的宿主内存快照。普通页面的值为 `None`。声明 `code.session` 的页面仅含这一项权限，
普通 `actions` 为空。`AppCode` 保存已读取的 `skill`、按角色名索引的 `roles`、修复次数上限
`max_fixes`、相对目录 `run_directory`、包版本 `version` 和内容摘要 `digest`。

快照与所在页面共用 `AppPage.revoked` 撤销信号。消费方在使用快照时仍需检查当前实例与注册有效性，
不能把版本号或摘要当作授权。端口不负责读取包路径、选择工作区、执行命令或把指令正文序列化给页面。

## GitHub 插件中心（当前实现）

`PluginHostService::plugin_center` 提供可选的 `PluginCenterService`。
`catalog`、`entry`、`file`、`preview` 和 `confirm` 对宿主管理端开放，`CenterFile` 仅描述
文档、图片与安装包。应用的 `PluginContext` 和 `HttpCapability` 不持有这些方法。
