# arkd 组合根设计

## 职责与边界

`apps/arkd` 是唯一允许了解全部具体实现的组合根。它创建配置、会话存储、模型客户端、工具、子代理
执行器、基础能力、服务器状态和 shutdown supervisor，并把实现注入端口。

`wiring` 仅做显式装配，不能包含业务规则、平台特例或生命周期状态机。新增实现应先落入所属 crate；
只有装配代码才允许在这里引用多个实现 crate。`wiring::build` 按装配阶段拆为一组私有步骤函数
（`prepare_runtime` → `build_platform_services` → `assemble_plugin_host` → `select_model` →
`assemble_agent_surface` → `build_tool_runner` → `assemble_turn_pipeline` → `assemble_app_state`），
步骤间经 `Assembly`/`PlatformServices`/`AgentSurface` 三个结构体传递；每个函数仍只是显式装配，
不引入业务分支。

入口命令：`serve`（常驻 HTTP/SSE 运行时）与 `run`（[headless 单回合](../requirements/headless-run.md)，
含 `--review` [审查预设](../requirements/review-preset.md)）。

`arkd serve` 默认监听 `127.0.0.1:18890`（来自 `ark_config::DEFAULT_PORT`）。
显式 `--port` 仍优先，桌面宿主固定传 18891。`arkd run` 默认用 0 请求临时端口。

产品版本（当前实现）由应用的 `build.rs` 通过 `scripts/product_version.rs` 读取根 `package.json`，
编译时写入 `ARK_PRODUCT_VERSION`。`arkd --version`、内置 Web HTTP 授权、外部 MCP 注册表和
`AppState.version` 共用该值。直接运行 Cargo 和桌面构建使用相同来源，运行时无需读取源码目录。
Cargo 工作区版本仅标识 Rust 包，发布脚本不再改写它。

`TurnSource::text()` 是父回合正文的唯一访问入口。技能匹配和用户消息构造与服务层的校验使用同一正文。
自动续跑没有用户正文，自动恢复仍按恢复链定位原条目。

### 技能扫描目录（当前实现）

装配时把配置快照的额外目录与排除项交给 `SkillRuntime`。每次读取配置源时取得最新设置，
路径展开与扫描范围由技能模块决定。移除目录不删除技能文件。

## 持久化目录

默认根为 `~/.arkd`，CLI 默认传入 `--data-dir ~/.arkd/data` 与
`--workspace ~/.arkd/workspace`。组合根通过 `RuntimePaths` 创建 `data`、`config`、`log`、
`skills`、`mcp`、`tasks`、`workspace` 和大小写严格的 `IM`，并按
[持久化目录需求](../requirements/persistence-layout.md)装配各 store。启动不会搬迁或删除旧文件。
显式 `--workspace` 只覆盖实际工具工作区；recent 元数据仍写入分类后的
`workspace/workspace-recent.json`。
`run` 复用同一 `wiring::build` 装配，但**必须经真实 HTTP/SSE 边界驱动自身**（进程内 reqwest 客户端），
不得为 headless 另开一条绕过授权与事件语义的内部路径；其日志经 `TracingConfig::to_stderr`
走 stderr，stdout 只承载模型输出。`run` 在 `AppState` 上关闭 automatic followups：显式回合仍走完整
授权与执行路径，但 pending completion、模型失败恢复和回合后的自动续跑均不得开启后续模型调用；
显式回合完成后只累计完成计数并停机，保证“一次性回合”不会被后台工作延长。

长期 memory 由组合根以同一 `data_dir` 创建 `ark_store::MemoryFileStore`，再用 `MemoryAdapter` 注入
`BaseServices`。业务校验、JSON 恢复及并发控制不位于组合根。
附件由组合根以同一个 `data_dir` 创建 `ark_store::AttachmentStore`，并以 `AttachmentStore` 端口注入
`AppState`；大小上限使用存储 crate 的 `DEFAULT_MAX_ATTACHMENT_BYTES`。组合根不解析上传内容或决定
附件路径。原生文件夹选择框同样由组合根提供实现：`NativeFolderDialog`（`base.rs`）在 macOS 走
`osascript choose folder`（rfd 需要 `NSApplication.run()` 事件循环，而 arkd 主线程运行 tokio）、其余
平台走 `rfd`，经 `FolderDialogService` 端口注入 `BaseServices`；取消与启动失败折叠为 `None` 并记 warn。
帮助菜单的打开日志目录同样由组合根提供 `NativeLogDirOpener`（`base.rs`）：构造时持有
`RuntimePaths.log`，实现 `LogDirectoryOpener` 先 `create_dir_all` 再经 `open::that` 交系统文件管理器打开，
经 `LogDirectoryOpener` 端口注入 `BaseServices`，保证打开的目录与实际 `arkd.log` 写入目录一致（见
[帮助菜单需求](../requirements/help-menu.md)）。

回合启动时，组合根把 `TurnJob.attachment_ids`（已由边界层按 `attachment_associated` 事件校验过）
交给 `TurnEvents::with_attachments` 写入 `turn_started` 作审计。附件 v2 第二期起，组合根另以
`attachment_seed::resolve_attachments`（纯函数，唯一决策点）在种子构建时解析这些 id：图片仅当
provider 的模型目录显式声明 `supports_vision`（`ProviderStore::resolve_turn`，`None` 视为未声明）
才读字节并以 base64 注入 `ModelMessage.images`；非图片/降级/超预算（每回合 20 MiB）/
读取失败的附件以 `preview_text` 拼入用户消息文本，随持久 item 进入历史回放。每个附件的传递结果
记入 `turn_started.attachment_outcomes`，并且同一记录随 `TurnEvents` 交给 reactor 写到本回合的
`UserMessage` item（`ThreadItem.attachments`，serde default 向后兼容）：item 是渲染数据源，
重载历史后 UI 才能渲染与 live 流一致的附件 chips——`turn_started` 只在本回合可观察。
agent 不读取文件系统；坏附件不得使回合失败。
关联回放不经过组合根——它由 `SessionStore` 的事件投影提供。

steer 附件复用同一套种子规则：组合根为每个父回合创建一个 `AttachmentBudget`，初始种子与所有 steer
共同消费同一个 20 MiB 图片预算；注入 reactor 的 `steer_attachment_resolver` 每条 steer 只解析一次，
同时返回图片与投递结果。子代理 reactor 注入 `None`，保持纯文本 steer。子回合 abort 后不读取旧回合
的最后 assistant 消息作为摘要，只允许 Completed/Aborted 的本次运行按新线程记录生成结果。

`wiring/turn_common.rs` 是父/子两条 turn 路径的**共享规则宿主**，属本模块"仅装配"约束的显式例外：
seed 静态前缀（prompt-cache 字节一致不变量的唯一构造点）、技能动态尾、工作区解析、每回合 limits、
hook 包装的工具执行与 `ReactorSpec` 构造都住在这里。理由是结构性的——两条路径必须共用同一份规则才
不会漂移；除该文件外，`wiring` 仍不得包含业务规则。静态前缀里的 `SYSTEM_PROMPT` 是版本化资产：
指引模型对长任务先 `todo_write` 建计划、完成或改向时更新（只提工具名，不把 checkpoint 的结构化
行前缀当模型契约）；修改它意味着一次性的 prompt-cache 全量 miss，提交信息必须显式声明该代价。

模型客户端每回合重建：provider 表解析后经 `model::select_with_tuning` 读取 live 快照的
`tuning.model_phase_timeout_secs`（0 即 ark-llm 内置默认）传给 `with_timeout`，该调优字段因此 Hot
生效、无需重启。父子两条路径（`wiring/turns.rs` 与 `child.rs`）以及组合根初始装配（`wiring/mod.rs`
的 `select_model`）都必须走这一入口，不得绕过 tuning 直接构造 `HttpModelClient`。
2026-11-26 追加两句（同一次 miss）：其一告知模型存在 `<server>.<tool>` 形态的 MCP 工具（如
playwright 浏览器类），并规定 web_fetch 404/SSRF/反爬失败时重新推导 URL 或改用浏览器工具、不得
原样重试——实测模型按读到的源码目录枚举工具集，从不读注入的 schema，浏览器工具因此从未被想起；
其二规定后台派发后等待完成通知，不得用 bash_output 轮询 child id 或在 bash 里 sleep——实测一次
回合主线程连发 sleep 90/240/300 等待子代理，被 storm breaker 抑制后仍继续轮询已被逐出的 child id。
2026-11-27 补全第二句的接收机制（再一次 miss，提交信息已声明）：完成通知只唤醒**之后**的回合，
因此后台派发后要结束回合；回合内就需要结果则用 `background: false` 前台派发——只写"停下等通知"
仍会让模型在回合内 sleep 空转（该失败模式跨会话复发两次，情节与分钟数口径见 modules/ark-tool.md
的 delegate 条目）。

## 插件页面发起的任务（当前实现）

组合根实现 `TurnRunner::plugin_agent`。每次按当前默认 provider 和配置快照创建有用量计量的模型，
兼容旧的 `model_providers`。无可用配置时不把本地回显当作模型答案。任务使用独立的线程与回合
标识，只向 `ark-server` 交付模型、生成参数、预算及可选的只读搜索适配器，Code 工具目录和
工作区句柄不进入任务。装配只有在宿主批准了搜索时才解析专用 MCP 绑定。

## 子代理装配

child executor 在此复用同一个 `ark-agent` `Reactor`，并桥接 cancel/steer、工具集和会话 writer。
它不能创建第二套 agent framework，也不能让模型指定任意 workspace。`ConfigSubagentPolicy` 把
`subagents`（Hot）实时转成 `SubagentPolicy`，同一快照既驱动 delegation runtime 的预算，也经
`delegation_tools(runner, Some(policy))` 驱动 `delegate_task` 的 `default_background` 派发默认。
父子注册表在装配时通过 `ToolRegistry::share_dynamic` 共享插件与 MCP 动态工具组。
内置表保持独立，子表不含 `delegate_task` 和 `todo_write`，委派最大深度仍为 1。

父回合向 `ParentTurns` 注册当轮的供应商、模型、权限及可选交互审批通道。child 在排队前绑定有效配置，
执行时按最新父线程权限收紧，并重新获取选定供应商的凭据。交互子任务通过父回合审批。provider 请求与
父 provider id 均先 trim/过滤空值，只有规范化后真正切换 provider 才
丢弃父模型覆盖；显式指定同一 provider 而未指定 model 时继承父模型。child 报告只汇总当前 `turn_id` 的
Usage/ToolCallStarted，resume 不重复计入前序回合。

父回合开始前由组合根读取 `SessionStore` 的父事件，调用 `ark-agent` 的纯 inbox 投影并作为动态 system
source 注入 reactor。父回合成功后再追加 completion acknowledgement；写入失败记录告警并保留下一回合
的至少一次投递，不能把已经完成的模型回合改写为失败。

普通父回合读取 completion 生命周期事件。自动续跑与调度器统一调用 `replay_auto_delivery_events`，
结合回合启动事件排除已耗尽的通知。组合根的完成处理必须保持“注入 → 正常完成才确认 →
下一回合不再注入；失败或中断不确认”的顺序。

组合根在 delegation hydrate 前订阅 completion wakeup，listener 先调用 `ark_server::deliver_child_notice_now`
在自动跟进、子代理和自动续跑均开启时尝试把结果注入当前活动父回合。
种子在首轮前认领通知 ID，清理启动窗口内排队的重复项；收尾按 ID 去重后逐条确认。
注入成功则不排程自动续跑，失败才转发给 `ark-server` 的
per-thread supervisor；lag 时扫描线程并由持久 inbox 去重恢复。`AgentTurnRunner::run_turn` 在
`reactor.run` 返回后、`finish_parent_turn` 复查 durable inbox 之前关闭该回合的 steer/notice 接收，
使复查之后到达的完成通知注入失败并走持久 inbox 兜底。启动和 `subagents.auto_continue` 热开启
同样扫描未确认 inbox。启动扫描在策略关闭时本次不投递，但若确有未确认通知，会以
`auto_continue_disabled`（或 `subagents_disabled` / `automatic_followups_disabled`）为原因记一条汇总
`INFO`，避免"开关关着"和"唤醒丢失"在日志上无法区分（见 [ark-server](ark-server.md)）。自动 continuation 复用 `AgentTurnRunner`，以独立 system-source 作业类型启动，
不调用 `push_user`，因此不会伪造用户消息；其 provider、workspace、预算、sandbox 和 gates 与普通父回合
走同一路径。

自动恢复（`TurnSource::AutoRecovery`）复用 `AgentTurnRunner`。组合根从同一份交互事件快照
获取失败原因、已完成回合集合和当前恢复链的起始回合。恢复尝试沿用该起点，新的显式回合替换起点。
在起始回合取第一条 `UserMessage`，由 `ark_agent::model_history_with_user_index` 按条目 ID
定位投影位置。仅在该位置更新本次授权解析出的图片与预览，原始持久条目及后续 steer 均保留，
即使 steer 文字完全相同或含原请求前缀。
`answered_after_last_user` 只认成功终结回合的助手回复，失败片段和工具结果不算回复。
原请求存在且未回答时，恢复不重复落盘用户消息。若检查点已将原条目折叠，仅在本次模型上下文
中将请求补在检查点之后、后续更正之前。日志不可读、原条目缺失或请求已回答时，保留本次输入
并走新消息落盘路径。
用户、IM、Scheduled 回合永不去重。恢复作业同时保留失败回合已授权的附件 id，并在回合注册前重新授权；
退避期间出现的新回合会改变 lifecycle epoch，使旧恢复在注册门内失效。

父回合使用 `InteractiveGates`，该实例同时注入 `AppState` 的 HTTP handler 与 `AgentTurnRunner` 的
`ReactorConfig`。仅 `serve` 的显式 `TurnSource::User` 直接使用它；headless `run` 的所有回合，以及
`serve` 中的 `TurnSource::Scheduled`、`TurnSource::Im`、`AutoContinuation`、`AutoRecovery`，在每回合
开始时按当前 `approvals.on_unattended` 快照以 `AllowAllGates` 为内层构造 `AutoDenyGates`。规则与
无人值守处置都在下一回合 Hot 生效。无人值守子任务按 `on_unattended` 处置。
交互父回合不得回退为 `AllowAllGates`，否则审批和用户输入卡片会变成无法影响执行的装饰。

每个父/子回合在开始时读取同一份 provider 配置：自定义 headers、temperature 和 max_tokens 传入
`ModelSeed`，不会被设置页静默忽略。在此之上，线程级运行时覆盖（`ThreadRuntimeSettings`，经
`PATCH /v1/threads/{id}` 持久化到 thread.json）在回合入口一次性捕获，只影响后续回合：

- `runtime.workspace` 非空时经 `turn_common::resolve_workspace` 覆盖进程 workspace lease；
- provider/model/reasoning_effort 经 `resolve_thread_provider`（`wiring/turns.rs`）从存活 provider
  表解析：显式 `provider_id` 必须可解析，`model` 仅在显式给出时覆盖目录模型，空 `reasoning_effort`
  视为未设置（不发空提示），协议映射见 [ark-llm](ark-llm.md)；覆盖模型还会经
  `resolve_for_model` 的 served-model 校验（带非空清单的条目拒绝不在清单的模型，错误列出可服务
  模型；无清单/空清单条目放行）。默认路径（未显式给 `provider_id`）在表无可用条目时返回
  NotFound，`resolve_thread_provider` 据此降级为 `None`，保留 `model_providers`/本地模型的
  legacy 回退（headless 无 provider 冒烟依赖它）；具名 provider 失败则是带诊断的真实错误。
- `runtime.autonomy` 决定该回合的 sandbox 档位（定时任务的 `unattended` 缺省即写这个字段）。

模型与目录流量的 `reqwest::Client` 由组合根经
`ark_http::transport_client`（同一 `HttpPolicy` 的代理/TLS 设置；SSE 流式响应不设 client 级总超时）
注入 `HttpModelClient` 与 `ModelCatalogClient`。`transport.rs` 独立构造模型、目录和 IM 所需的客户端。
构造失败只记录通道及错误码，不能记录可能带凭据的代理地址。受影响的请求明确报告传输不可用，
不得改用默认客户端。已选远端模型不能因此降级到本地模型。未配置供应商时的本地执行保持原行为。
供应商探测与目录共享注入的连接池。

回合的 compaction threshold 完全由模型上下文窗口推导，不再是可调配置：`wiring::limits_for_turn`
按 `ark_llm::COMPACTION_TRIGGER_RATIO`（80%，与渲染层上下文环的警示水位一致）乘以窗口并预留条目
`max_tokens`；未声明窗口的模型按默认窗口 `ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`（256K，与设置页
模型清单的兜底一致）推导，压缩不被禁用；运行时在 provider 未声明窗口时记录告警，提示用户补配真实上限。
已运行回合继续使用创建时快照；阈值始终存在，防止 prompt 无界增长。

桌面听写设置也由 `ProviderAdapter` 转发到同一个 `ProviderStore` 的 `speech_provider` 和
`set_default_speech_model`。组合根不创建第二份 store，不把语音服务注册为编程模型、工具或 MCP 能力。

`ProviderAdapter` 转发端口方法 `context_window_for(id, model)` 到
`ProviderStore` 的同名实现，供 `GET /v1/runtime/providers/context-window` 会话水位端点与 MCP 工具
`provider_context_window` 使用；适配器保持机械转发，不复制窗口选取规则。

会话标题不再经模型生成：首轮启动时由 `ark-server` 从首条消息开头截断命名（见 [ark-server](ark-server.md)），
组合根不装配任何标题模型端口（`TitleModel` 已从 `BaseServices` 移除）。

工作区由组合根持有 canonical-root/generation 状态。父回合在 runner 入口捕获 lease，动态 prompt 和所有
工具调用都使用同一 root；子回合继承 delegation tool context 的 workspace。切换只改变后续回合，且必须
在没有 parent/child active run 时完成；它不会重启 arkd、sidecar、端口或 data-dir。

recent workspace descriptors 是可重建的展示数据，以 canonical 路径 best-effort 原子写入
`<root>/workspace/workspace-recent.json`。启动时缺失或损坏的文件按空集合处理，失效、非目录、重复及当前 active
条目会被忽略；写入失败只记录告警，不能阻断 arkd 启动或 workspace switch。recent 不参与 lease、路径
containment 或任何工具授权判断。

Windows 上组合根会在保存 canonical root 前移除 `\\?\` verbatim 前缀，因此 WorkspaceView、模型 prompt
和工具运行器使用同一份可显示、可解析的路径。**descriptor 输出统一再经
`ark_common::path::normalize`**（active 与 recent 一致）：会话列表按 `ThreadSummary.workspace` /
active root 的字符串精确分组，线程覆盖存的是 normalize 形态（`C:/w`），descriptor 若输出 canonical
反斜杠形态（`C:\w`）会把同一根拆成两个项目组；存储/比较键统一为 normalize 后的字符串。

UI catalog 由组合根创建唯一 `UiBus`：授予本构建实际具备的能力，以 `ark.builtin.code-ui` 注册 Code 页与
五个右侧面板，再以 `BaseServices::with_ui` 注入 server。注册句柄必须 `forget()` 活到进程结束，否则 drop 即
撤销路由。组合根不得再维护第二份页面或能力清单。

本地插件同样走这唯一的 `UiBus`。`plugin_host::assemble` 在 UI 段之后、连接动态工具发布端口之前构造一组共享实例：一个 `HttpBus`（默认 `HttpPolicy`、`CredentialVault` 与容量受限的
`InMemoryDiagnosticSink`）、一个独立的 `ark_mcp::McpBus` 和一个 `PluginHost`（根为 `<root>/data/plugins`）。
装配只做构造与转发，不按 `plugin_id` 分支；装载策略、隔离与 fail-closed 撤权都在 `ark-plugin` 内部。
`HostHandles.events` 恒为 `None`：平台句柄暴露原始事件 sink，交给插件就能向任意 thread 追加事件，
本版不需要这个能力，所以它不存在而不是被隔离模型解释。

`build_tool_runner` 向插件宿主和外部服务注册表注入同一 `ToolPublisher`。
安装、重载、启停与卸载由宿主同步发布或撤销对应来源。外部配置变更只重发现该服务。
父子回合从一次 `RegistryToolRunner::for_turn` 获取工具描述、并发声明和执行身份，
后续派发时仍需核对存活注册。接口诊断读取同一注册表的一次快照。

运行时自有的 `web_fetch` 工具（见 [web-fetch-tool 需求](../requirements/web-fetch-tool.md)）
复用插件的 `HttpBus`：组合根在装配时以 `HostAllowlist::allow_all()` 注册 `ark.builtin.web`
egress 授权（该构造器对插件清单路径不可达），并把同一能力注入父/子两个工具表的
`ark_tool::web_tools`。内置出口的 SSRF 拒绝在工具层，本组合根不为它写任何分支逻辑。

插件声明的外部 MCP 服务使用宿主签发的插件 ID 登记。启动复检后、外部发现前，
组合根将启用且通过检测的声明交给 registry 核对。核对失败时未验证的条目保持隔离，手工项仍可使用。

启动与热更新的装载结果通过 `GET /v1/runtime/plugins` 读取。组合根只持有运行时和句柄，
不重算报告。启动时连接所有启用的外部服务，单个服务失败记入服务状态，其他服务继续运行。

组合根还注册 `load_skill`：它读取 `SkillRuntime`
的已扫描正文快照，避免 `ark-tool` 反向依赖 skills 实现，并在返回正文前带一行
`Skill directory:`（skill 包 root，与注入头部一致）。
`request_user_input` 属于内置工具集，随 `ark_tool::builtins()` 在父/子两个注册表中可用；
其执行由 `ark-agent` 的用户输入 gate 拦截，组合根不为它写任何特例。
组合根只把 `ark_server::TodoWriteTool` 注册到父线程工具表；工具实现位于
`ark-server::service::todo_tool`，持 `Arc<dyn SessionStore>`，把模型给出的完整待办清单以权威
`TodosUpdated` 事件写入当前线程事件流。校验（条数上限、id/title 非空且 id 唯一、标题最多 500 个
Unicode 字符）与 checkbox 渲染（`[ ]`/`[~]`/`[x]`）以 `ark_server` 根精确导出的
`validate_todos`/`todo_marker` 为唯一宿主，HTTP `POST /v1/threads/{id}/todos` 与本工具共用；可预期失败
（校验不过、线程不存在）以 `ToolOutput::err` 返回给模型，只有意外 I/O 错误才走 `Err` 路径。子注册表
刻意不含它：子回合写入的是 child 线程的事件流，父侧 Plan 投影读不到，注册只会诱导模型做无效写入。

生命周期 hooks（[需求设计](../requirements/hooks.md)）的唯一执行宿主是 `apps/arkd/src/hooks.rs`：
父回合 `ToolRunnerAdapter` 与子回合 `ChildToolRunner` 都经 `run_around` 组合器包住工具派发，
每次调用从 config 快照现读 `hooks`（`Hot`）。exit 2 拦截、其他失败放行、post stdout 回注的
语义只在这一处实现。Unix 沿用独立 process group；Windows 为每次 hook 创建私有 Job Object，直接
进程以 `CREATE_SUSPENDED` 启动，分配 job 后才恢复主线程，因此后代进程不可能在归属确定前逃逸。
超时、执行器错误或 future 丢弃时由 job owner 终止整棵树，即使直接父进程已先退出且后代仍持有输出
管道；正常输出完成后 disarm，只关闭 job 句柄，不改变既有后台进程存活语义。该生命周期只在 hook
宿主内实现，不复用或修改 shell session 的 kill/PID 安全边界。

回合种子中的 `conversation_history` 委托给 `ark_agent::model_history`，由 agent 模块统一完成 durable
item 到模型历史的角色保持投影。store 已把 `ToolCallStarted` + `ToolCallFinished` 折叠为内嵌 output 的
`ToolCall`；投影保留 assistant 的 `tool_calls`，后接与活回合同一份有界投影（`project_tool_output_with_ref`，
16 KiB 预算、头尾保留并标注省略字节与 `read_tool_output` receipt）的 `ModelRole::Tool` 结果，并按
`(ToolPayload.turn_id, round)` 分组、`ToolPayload.round_index` 排序把同一模型轮次的调用重建为一条
assistant 行，使下一回合的请求字节与上一回合最后一次请求一致。被拦截的 `request_user_input` 在
`UserInput` item 上携带 call 身份，因此既保持单张卡片又能参与同一 assistant 行重建。
只有带 `ItemMarker::ContextCheckpoint` 的 `Notice` 才回放为 system checkpoint，普通 Notice 和用户/工具
文本中的同前缀内容不参与识别。非终态 `ToolCall` 不回放，时间顺序不变。

父回合 seed 分成两段：`ModelSeed.messages` 只放字节稳定内容（静态前缀 → 项目指令 → 重放历史），
其余动态上下文（skill 指令与目录、委派策略、memory、completion inbox、线程计划）放进
`ModelSeed.dynamic_tail`，由 reactor 追加在每个请求的最后。组合根只负责分段，不实现预算或选择规则；
这样上一回合的请求整体成为新请求的前缀，provider 的前缀缓存才能复用。

子回合同样重放自己的会话：`child_seed` 的顺序是静态前缀 → 角色行 → 项目指令 → skill tail →
`conversation_history(child)`（与父路径同一 `ark_agent::model_history` 投影），本回合的
`ctx.prompt` 由 reactor 追加在其后。这使 resume 成为真正的续跑：子代理保留自己此前的回合、工具结果与
回答，新消息落在历史之后，而不是从零重开一段对话。重放段在 skill tail 之后，因此首次运行的
`messages` 前缀字节不变，续跑仍然延伸它；`dynamic_tail` 保持为空。

审批规则（[需求设计](../requirements/approval-rules.md)）在回合入口接线：父路径与子路径都用
`ark_tool::ApprovalPolicy` 包装既有 autonomy 策略（每回合用配置快照构造，规则属 Hot）；reactor 侧
gate 按回合来源选择：交互 User 回合注入 `InteractiveGates`；无人值守来源以 `AllowAllGates` 为内层
构造 `AutoDenyGates`。`approvals.on_unattended=deny`（默认）时审批请求立即被结构化拒绝，`allow` 时
立即批准，两者都不注册交互 gate；`AppState` 仍持裸 `InteractiveGates` 供交互 HTTP handler resolve。

用户长期 memory 也走动态尾部：`run_turn` 在 skills 目录之后、completion inbox 之前，每回合重新读取
`<root>/data/memory.json` 并追加**至多一条** `[user memory]` system 消息（按 `created_at` 升序，拼接后
按 UTF-8 字符数限 4096，超限整条丢弃最新条目并追加 truncated 尾注）。读取或解析失败只记 warn 并跳过注入，
空 store 不注入，均不影响回合结果。

项目指令文件（[需求设计](../requirements/project-instructions.md)）由
`ark-workspace::project_instructions_seed`（唯一发现与截断宿主）在回合生效工作区根按
`AGENTS.md` → `CLAUDE.md` → `README.md` 优先级取第一个命中文件，读为**一条
`[project instructions]` system 消息**（父路径放在静态前缀之后、重放历史之前；子路径在角色行之后、
skill tail 之前）。它不进入静态前缀（工作区相关文本会破坏父子共享的 prompt-cache 字节稳定不变量），
但对单个线程而言它是工作区常量，放在历史之前可以跨轮次与跨回合留在缓存前缀里；
读取失败、非 UTF-8、空文件按未命中处理并记 warn；UTF-8 字节数限 32 KiB，按字符边界截断。

默认委派策略由 `delegation_policy_message` 按运行时模式、`TurnSource` 与当回合 `SubagentSettings`
快照映射为一条 `[delegation policy]` 动态 system 消息：仅 `serve` 的 User、IM、AutoRecovery 且子代理启用、
`default_background=true` 时注入。它要求实质编码、调查和多步骤执行默认后台委派，主会话保留计划、沟通与
最终汇总；简单对话和微小查询直接处理。headless、Scheduled、AutoContinuation、禁用子代理与关闭默认后台
均不注入。该消息位于项目指令之后、memory 与 completion inbox 之前，绝不进入父/子共享静态前缀，也不
出现在 child seed 中，因此既保持 prompt-cache 字节稳定，也不会诱导没有 `delegate_task` 的 child 再次委派。

持久计划（goal + todos）同样走动态尾部：`run_turn` 每回合从线程事件流重投影 `PlanView`
（`ark_server::plan`，只回放 `ark_server::PLAN_EVENT_KINDS` 这一有界词汇，不克隆整份历史），经
`history::plan_seed_message` 以
`[thread plan - current objective and progress]` system 消息注入 seed 末尾（最贴近新用户消息）。
todo 行使用共享的 `[ ]`/`[~]`/`[x]` 词汇（`ark_server::todo_marker`），与 `todo_write` 工具的
回显一致。这使计划面板内容对上下文压缩免疫：压缩只折叠历史消息，seed 每回合从事件流重建，
非完成待办因此始终留在模型可见的最近尾部；回合内压缩生成的 checkpoint 也将 checkbox 行纳入
结构化事实（见 ark-agent 设计），双重防遗忘。

## 持续目标的回合装配（当前实现）

[Goal](../requirements/goal.md) 首轮使用真实用户输入，后续复用系统续跑来源及无人值守审批，
不重复写入用户消息。仅在当前回合 ID 与活动目标的 owner 一致时，在原计划动态尾部
补充轮次和回复约定。非所属回合不注入该执行目标，被动计划仍按原规则注入。
不更改静态提示和工具表，不单独调用模型判定完成。

## 定时任务装配

组合根以 `<root>/tasks` 创建 `ark_store::ScheduleFileStore`,注入 `ark_ports::ScheduleStore`;
任务表独立于 `config.json`:运行时每次完成都会重写它,高频变更放在 settings 文件里会与配置存储的
版本机制相互干扰。`wiring/mod.rs` 因此:

1. 构造 `Arc<SchedulerService>`,与 `FileSessionStore`、附件存储并列;
2. `AppState::with_schedules(Arc::clone(&schedules))`,让 `/v1/schedules` 路由拿到同一个实例;
3. 在 `state` 定稿之后最后调 `schedules.spawn(state.clone())` —— 循环的第一个动作是
   `reconcile`,它必须看到所有路由将来的那个 state;
4. 调度循环订阅 `shutdown_receiver()`,在 `Ctrl-C`/drain 只置标志位的路径上靠每轮 tick 顶部的
   `is_shutting_down()` 收敛。

IM 渠道编排（`ark_server::ImService`）走同一模式：`wiring/mod.rs` 用 `<root>/IM` 创建
`ark_store::ImFileStore`，注入 `ark_ports::ImStore`；适配器的 `reqwest::Client` 由组合根经
`ark_http::transport_client`（与模型流量同一 `HttpPolicy` 代理/TLS 设置）构造，长轮询渠道
以 `client_timeout=None` 传参。构造失败时仍装配渠道存储，仅在客户端可用时装配二维码登录流。
`AppState::with_im` 挂到路由后，`serve` 在 `main.rs` 于
`schedules.spawn` 之后调用 `im.spawn(state)`——headless `run` 同样不启动 IM 连接。

执行直接复用注入的 `TurnRunner` 与 `start_turn` 校验路径(与自动 continuation 同一先例),
不新建第二执行通道。见 [定时任务需求](../requirements/scheduled-tasks.md)。

## 待审计划：token 优化装配

见 [token 消耗优化需求](../requirements/token-optimization.md)。组合根负责提供静态前缀、带 kind/mandatory
的 typed dynamic sections、工作区/prompt/tool catalog 的稳定缓存输入，并注入线程作用域的
`ToolOutputReader`。动态预算选择与 plan 去重规则留在 `ark-agent`，cache 能力判断与协议映射留在
`ark-llm`，读取业务规则不进入 `apps/arkd`。该计划尚未实现。

## 验证

装配变更至少执行 `cargo check -p arkd`；涉及运行时、存储或并发时执行 workspace 测试，并验证启动/停机
收敛路径。

## 当前实现 · 回合输入装配

父回合在处理附件前解析一次供应商，首条消息和后续 steer 复用同一识图声明。装配端读取恢复事件并重新授权附件，调用 ark-agent 的恢复投影生成历史和待写入消息。

## GitHub 插件中心（当前实现）

`plugin_host::assemble` 将 `RuntimePaths.root/cache/plugin-center` 和产品版本注入插件宿主。
装配时不联网。管理端使用 `BaseServices::plugins` 获取同一宿主，分发规则由 ark-plugin 实现。
