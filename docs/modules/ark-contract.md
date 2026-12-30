# ark-contract 模块设计

## 职责与边界

`ark-contract` 是 HTTP、SSE、MCP 与 React 渲染层之间的 wire DTO 唯一真源。它依赖
`ark-common`，但不得包含端口 trait、持久化实体、内部查询对象或业务实现。

当前公开面包括线程/回合/子代理 DTO、运行时事件、渲染 item、能力目录、配置视图、provider 与
skill 视图，以及插件宿主的只读报告（`PluginHostReport`、`PluginEntry`、`PluginDiagnosticView`）。
后三者的贡献项（pages/panels/tools）由宿主从真正拥有它们的总线汇总，本 crate 只定义形状，不保
平行清单。wire 字段全量使用 snake_case 命名（生成的 TypeScript 同名，如 `thread_id`、`prompt_tokens`），
child-runs 系列曾有的 camelCase 例外已随生成类型管线移除；子代理路由的查询参数名同为 `parent_thread_id`/`thread_id`/`since_seq`（无 camelCase 别名）。新增字段不得引入其他命名风格。

供应商完整条目 `ProviderEntry` 和脱敏视图 `ProviderView` 使用两个可选的模型 ID 数组。
`speech_models` 列出听写候选，其中同时登记在 `model` 或 `models` 的 ID 也可对话，其余仅用于转写。
`video_models` 只记录已登记对话模型的视频能力声明。编辑时省略语音清单保留原值，省略视频清单
保留仍在对话清单中的 ID。任一清单显式传 `[]` 即清空该项。识图仍使用各模型的 `supports_vision`。
`ProviderListResponse.default_speech_model` 是独立的 `SpeechModelSelection`（供应商 ID 和模型 ID），
缺席时使用系统听写。普通模型字段与供应商列表保持向后兼容。

供应商编辑对象的可选 `speech_protocol` 使用 `SpeechProtocol`，省略即沿用已有设置，显式 `auto`
恢复按所选模型自动解析。桌面听写通过 `SpeechProvider` 交换 `base_url`、`model`、`api_key`、
已确定的 `protocol` 及受限的认证 `headers`。未配置时整个对象为
`null`，已配置但无密钥时 `api_key` 为 `null`。该类型由 `ts_export` 生成，完整读取仅供桌面宿主，
不进入 `ProviderListResponse` 或 MCP 目录。调试输出只标明是否有密钥。

`SkillsSettings.excluded_dirs` 保存已移除的自动发现目录，可省略以兼容旧配置。
`SkillDiagnostics.root_aliases` 是配置拼写到扫描路径的可选映射，避免渲染层自行解析用户主目录。

`ResumeChildRequest.text` 是必填字符串，生成类型与 Web 调用均要求传入。缺失字段在反序列化时
默认成空串，便于 HTTP 边界对缺失、空白消息统一返回 `validation_error`。

`ThreadItem.marker`（`ItemMarker::ContextCheckpoint`、`ItemMarker::UndeliveredSteering`）是系统生成条目的结构化标识，取代按文本
前缀识别；判定入口是 `ThreadItem::is_context_checkpoint`（对历史无 marker 条目按前缀兜底，且
gated 在 `Notice` kind 上）。`UndeliveredSteering` 的 Notice 正文是未被模型消费的 steer 原文，渲染层按 i18n 加标签。取消原因词表与自治权词表不在本 crate：它们是纯共享词汇，宿主为
`ark-common`（`CancelReason`、`Autonomy`，见其模块文档）。

`TurnRequest.text` 的 UTF-8 字节数上限由 `MAX_TURN_TEXT_BYTES` 定义为 1 MiB；HTTP 边界在创建回合前执行该校验。

线程公开面还包括 `RewindRequest`（`turn_id` 或 `seq` 二选一）与 `RewindResponse`。`RuntimeEvent` 的
`thread_rewound` 是持久化的 SSE 重置通知，不是被删除历史的替代投影。
附件当前提供 `AttachmentId`、不可变 `AttachmentEntry`、Base64 JSON 上传请求/响应、关联请求/响应
和诊断 DTO。上传体的 `content` 是标准 Base64，原始字节不会进入附件元数据或任何事件流；下载字节是
独立的 HTTP 响应体。附件 ID 由服务端生成，客户端只能在读取请求中把它作为不透明字符串传回。

`AttachmentEntry.sha256` 是上传时计算的小写十六进制 SHA-256，只用于完整性与后续去重：存储仍以 UUID
寻址。该字段带 serde default，此字段存在前写入的元数据仍可读，空字符串表示未记录。

附件投递结果 `TurnAttachmentOutcome`（`attachment_id`、`original_filename` 可选、`delivered`
词表、`detail` 可选原因）同时出现在 `TurnStarted.attachment_outcomes` 与
`ThreadItem.attachments`：事件是单回合审计记录，item 是渲染数据源，两者内容相同、消费方不同
（见 `arkd` 与 `web` 模块文档）。`ThreadItem.attachments` 带 serde default 且省略空值，旧 item
与无附件 item 均不受影响；`TurnAttachmentDelivery` / `TurnAttachmentOutcome` 已进 TS 生成 barrel。

关联是授权边，而非第二份存储：`POST /v1/threads/{id}/attachments` 接受 `AttachmentAssociationRequest`
（只有 `attachment_id`）并返回 `AttachmentAssociationResponse`；重复调用不追写第二个持久化事件。
`RuntimeEvent` 新增 `attachment_associated`（`attachment_id` 为唯一业务载荷），是授权的唯一真源；
`ThreadDetail.attachment_ids` 与 `TurnStarted.attachment_ids` 都是它的投影或引用，不是额外状态。
`TurnRequest.attachment_ids` 可选且纯增量（默认空、序列化时省略空向量）：运行时在回合启动前逐个校验
该 id 已关联到**本线程**，本阶段只记录本回合引用了哪些附件，不向模型传字节。`TurnStarted` 的
`attachment_ids` 同样带 serde default，使旧日志可读。

链路分析 wire 由 `trace_stats.rs` 与 `trace_timeline.rs` 提供。时间线 span 的
`details: Option<Vec<TraceSpanDetail>>` 只挂在 `model_call` 行上:流式
`reasoning` / `assistant_message` item 是模型调用期间的子事件,不独立占时间轴,
以 `kind`(`reasoning` / `assistant_text`)、200 字 `text_snippet` 和 `started_at`
呈现。归属由服务端按包含 `created_at` 的最窄模型调用窗口 `[end-duration, end]`
决定;窗口外或旧日志无 `duration_ms` 的片段在本投影中丢弃(契约注释已声明),
全文仍以 thread detail 为真源。新类型 `TraceSpanDetail` / `TraceSpanDetailKind`
已登记 ts 生成根与 barrel。`TraceSpan.usage: Option<TraceSpanUsage>` 只在 `model_call`
行有值,是单次 `usage` 事件的逐字段快照(`TraceSpanUsage` 镜像 `Usage` 的 wire 字段,
不实现 `merge`);缓存计数/命中率/费用未上报时为 `None`,展示层不得推算补齐。

`ToolCallStarted/Finished`、`UserInputRequested/Resolved` 与 `TurnFailed` 携带可选
`item_id`，由 Rust 生产者通过 `ark_common::keyed_item_id` 生成；live 渲染层直接消费该 ID，
不再实现或镜像哈希算法。字段带 serde default 且空值省略，旧日志缺少时由存储投影按原 namespace
回退生成，保持历史回放兼容。

`CompactionCompleted` 在原有 `removed_items`/`checkpoint_chars` 之外记录 `prompt_tokens_before`、
`prompt_tokens_after`、可选 `actual_prompt_tokens`、`token_scale` 与 `microcompacted_tool_outputs`。
新字段均带 serde default，旧日志读为 0/1.0/None；它们用于诊断估算校准与渐进式压缩效果，不参与前端运行时决策。

`ToolStormSuppressed` 除 `tool`/`count` 外还携带 `arguments`（serde default，旧行省略时读为 null）：
被熔断抑制的调用必须留下"重复的是什么"的原始参数记录，且不要求审计方把抑制事件与配对的
`ToolCallStarted` 做跨事件 join。`ToolCallStarted` 另带可选 `round`（serde default，省略空值）：
记录发出该调用的 1-based 模型轮次，条目投影把它写进 `ToolPayload.round`，供下一回合按轮次重建
活回合发出的 assistant 行；旧日志缺字段时回放保持一调用一行。可选的 `round_index`（同样 serde
default）记录该调用在模型响应 `tool_calls` 数组中的 0-based 位置，投影写入
`ToolPayload.round_index`：派发会因审批、风暴抑制或取消重排调用，重放按该位置恢复模型原始顺序。
被拦截的 `request_user_input` 把调用身份（call id、参数、`round`/`round_index`）写在同一条
`UserInput` item 上，因此不新增渲染行。`with_seq` 的逐变体重写集中在
`event/with_seq.rs`；每行拼写一个变体的完整字段表，新增变体或载荷字段必须在此同步一行，
编译器的穷尽检查保证不漏。

`ThreadItem.model`（serde default，省略空值）记录创建该 item 的回合实际使用的 `provider:model`
标识：reactor 在回合开始时从注入的 `ModelClient` 取快照盖在开场的 `UserMessage` item（及 steer
补写的用户 item）上。标签随 item 走而不是读线程当前覆盖值，因为模型切换只对**下一回合**生效——
读当前值会给所有历史行贴错标签；web 在用户气泡时间旁渲染该标签。

`Usage.duration_ms`（serde default，省略空值）是该样本关闭的那次模型调用的实测墙钟耗时：只由
runtime 每轮结算的 usage 事件写入（`ark-llm` 解析的 provider payload 永远不带它，聚合不发明它）；
`merge` 对该字段使用严格聚合：仅当全部实际样本都有值时求和，任一样本未计时则聚合保持 None
（"未知"与 "0" 不混淆）；空的默认累加器不算一个未计时样本。

`ThreadUsageResponse.last_valid_prompt_tokens`（serde default，省略空值）是日志中最新的正
`prompt_tokens` 读数，用于恢复刷新后的上下文占用。provider 未返回用量时产生的全零样本仍计入
`samples` 和累计 token，但不能覆盖这个读数；从未出现有效读数时字段缺省，前端保持未知而不是显示 0。

`ContextUsage` 是运行时对单次完整请求的估算构成，四个互斥桶 `system_tokens`、`tool_tokens`、
`message_tokens`、`other_tokens` 之和等于 `estimated_prompt_tokens`；它不是供应商计费分项。
`RuntimeEvent::ContextUsage` 在对应的正 `prompt_tokens` usage 之后写入，`ThreadUsageResponse` 以
`last_context_usage` 与 `last_context_usage_seq` 投影最新一条，供刷新恢复和 live SSE 去重。旧日志没有
该事件时字段缺省，前端显示“暂无估算”而不是从渲染内容补算。

`TurnUsage.active_ms` / `ThreadUsageResponse.active_ms`（serde default，省略空值）是**活跃时长**
读数：回合（或整线程）从 `turn_started` 到终态的挂钟时间，扣除停在审批/用户输入门禁上的窗口，
加计 harness 重试/续跑的回合间退避；由 `ark-server` 的 `ActiveClock` 投影从回合生命周期与门禁
事件推导（见 `docs/modules/ark-server.md`），`gate_suspensions` 计数被扣除的门禁次数。渲染层不
自行计时，只消费该字段并在运行中回合上按秒延伸（上限为门禁 `requested_at`）。

`ThreadUsageResponse.last_seq: Option<u64>`（serde default，省略空值）是本次聚合覆盖的权威事件日志
水位，供渲染层区分 HTTP 已包含的 live usage 样本与仍需重放的 SSE 样本。空日志为 `None`；旧服务端
不返回该字段时，兼容客户端只能退回请求时的样本数基线，不能把 lifetime `samples` 当成实时尾部覆盖数。

`TurnStarted.auto_recovery: u32`（serde default `0`，序列化时省略零值）标记 harness 自动恢复
回合及其尝试序号：前一个回合因瞬态模型请求失败（`model_request_failed = true`）终结后，恢复调度器
以同一请求文本重开回合并把 1-based 尝试号写进该字段；普通用户/IM/自动续跑回合保持 `0` 且不出现在
JSON 里。消费方据此区分"用户发的消息"与"harness 重放的上一条消息"，并审计一个请求消耗了几次自动恢复。

`TuningSettings` 的首次启动默认值是 `max_rounds=1000`、`max_tokens=0`（不限）和
`max_tool_calls=1000`；它是设置页面与运行时配置的共享 wire 基线，其余字段保持类型定义的默认值。
`max_tool_calls` 与 `max_identical_calls` 同样以 0 表示"不限"（后者即关闭重复调用熔断），
语义由 ark-config 的 sanitized 与组合根边界共同保证，wire 层只在字段注释中声明取值范围。

`SubagentSettings.auto_continue` 的 serde default 为 `true`，默认及旧配置缺失值都会在后台 child 完成后
启动父 continuation，无需用户再次输入；显式 `false` 保留仅通知模式。Rust 生成的 TypeScript 使用同名
snake_case 字段。`SubagentSettings.default_background` 的 serde default 同样为 `true`：缺省旧配置保持
“委派不阻塞主会话”的默认行为，而不是回落到阻塞等待的前台派发。

后台子代理终态使用 `child_completed` 事件传递稳定 `notification_id`、状态、摘要/错误和用量；
消费者按通知 ID 去重，不得把 child 的完整原始转录复制到父线程。父回合正常完成后以
`child_completion_acknowledged` 确认已消费的通知；确认失败保留至少一次重投递语义。
`ThreadDetail.child_completions` 是 `child_completed` 的有界 wire/read model；它不取代事件日志，也不包含
完整 child 转录。当前 web 不把该字段恢复为主画布摘要卡，持久查看由 child-runs 查询和
`ChildRunsPanel` 承载。
`ThreadDetail.runtime` 只携带已持久化的每线程覆盖值（作为 PATCH 合并后的结果）；同一存活 `arkd`
进程内的短暂控制快照（active turn 与待处理 gate 的最小展示字段）位于 `ThreadDetail.runtime_snapshot`。
两者以 serde default 保持旧 detail JSON 可读；`runtime_snapshot` 绝不用于重建重启后的 waiter。
`ThreadRuntimeSettings` 的覆盖字段为 workspace、provider_id、model、autonomy、reasoning_effort，全部
可选；`reasoning_effort` 词表由 `REASONING_EFFORTS`（`off|low|medium|high`）定义，空串视为未设置。
PATCH 端校验与回合侧解析分别见 [ark-server](ark-server.md) 与 [arkd](arkd.md)，协议映射见
[ark-llm](ark-llm.md)。

线程创建与批量删除 wire：`CreateThreadRequest` 除 `title` 外接受可选 `workspace`（服务端校验后作为
线程覆盖种子，见 ark-server）；`BulkDeleteThreadsResponse`/`BulkDeleteSkipped` 是
`DELETE /v1/threads?workspace=…` 的按项目批量删除响应，`skipped[].code` 直接复用 `ArkErrorCode`
枚举（`conflict` 即运行中跳过），二者均已进 TS 生成 barrel。

`ThreadSummary` 的两个忙碌字段分工固定：`running` 只表示该线程有 in-flight 回合，
`children_active` 只表示该线程存在活跃（queued/running）子运行。二者都是进程内实时状态
（重启后恒为 false），且**不得**互相推导——后台子代理可能比父回合多活很久，把子运行折进
`running` 会让侧栏的回合转圈、完成 toast 与 `applyRunningFlags` 都继承子运行的生命周期；
反过来把回合折进 `children_active` 会让子运行视图误判父线程在跑回合。`children_active`
同样不参与 `durable_running_ids` 的"已结束"判定（子运行阻塞删除由 store 的
`ensure_no_active_children` 负责）。

## 待审计划：模型请求归因 wire

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划新增 `ModelRequestStarted`，并为
retry、`Usage`、模型失败/取消附加 request id；`LlmRound` 改为请求中心行，usage 与终态时间可空，失败和
incomplete 不补零。provider/model cache capability 进入配置 wire。不保存原始 prompt、arguments、tool
output、凭据或原始 provider 错误体。旧事件保持可读，新增字段需同步 `with_seq`、TS 生成根与 barrel。
该计划尚未实现。

## 持续目标（当前实现）

[Goal](../requirements/goal.md) 在 `PlanView` 上增加可选 `goal_run`。缺省仍是被动计划。
`GoalControlRequest` 的 `start/pause/resume/edit` 与旧保存目标请求分离，`GoalRunUpdated`
原子携带目标文本和执行状态。状态、回合上限、已用回合数、可选所属回合 ID 与原因随事件重放。
`GoalUpdated`、`GoalCleared` 终止此前的持续状态，老事件无需迁移。

## 类型生成

- Rust 类型派生 `serde` 与 `ts-rs`（JSON Schema 导出所需的 `schemars` 派生属计划，尚未引入）；
  前端只导入 `web/src/generated/` 生成物。
- 修改 wire 类型后运行 `cargo test -p ark-contract --lib ts_export`，再检查
  `git diff --exit-code web/src/generated`。
- 新增根类型只在 `ts_export.rs` 的 `wire_roots!` 清单登记一次，生成导出和索引。
- `RuntimeToolsReport` 和 `RuntimeToolEntry` 描述运行时工具目录，保持 version、names、tools 形状。
  参数描述在 Web 视为 unknown，服务端保留原始 JSON。

## 注意事项

错误码的通用定义当前位于 `ark-common::ArkErrorCode`，而非本 crate；这是当前实现的明确例外。
若未来迁移错误码，必须一次性更新 HTTP、SSE、MCP 和生成的 TypeScript，不能保留双源。
附件生命周期新增的 `mime_mismatch`、`attachment_in_use`、`attachment_not_associated` 同样先落在
`ark-common`，再经同一生成链路进入 `web/src/generated/ArkErrorCode.ts`；新增 code 时必须同时在 web
侧提供 `error.hint.<code>` 文案。

工作区 wire 包含 `WorkspaceView`、`SwitchWorkspaceRequest` 和 `WorkspaceDiff`。后者独立于线程
Changes 投影，明确提供 staged/unstaged/untracked、rename、二进制、patch 上限和 truncation；所有
generation 均以 JSON number 输出。

定时任务 wire 由 `schedule.rs` 提供：`ScheduleKind`、`RunStatus`、`TaskSchedule`、
`ScheduledRunRecord`、`ScheduledTask`、`ScheduledTaskListResponse`、`CreateScheduleRequest`、
`UpdateScheduleRequest`，以及 `MAX_SCHEDULED_TASKS`(100)、`SCHEDULE_TITLE_MAX_BYTES`(200)、
`SCHEDULE_RUN_HISTORY_LIMIT`(10)、`MIN_EVERY_MINUTES`(1)、`MAX_EVERY_MINUTES`(525600)、
`DEFAULT_TIME_OF_DAY`("09:00")、`DEFAULT_SCHEDULE_AUTONOMY`("unattended")。

关键形状约定：`UpdateScheduleRequest` 的每个字段都是合并语义（缺省即保留），清空可选文本靠发空串，
由归一化折回"未设置"；`ScheduledTask.enabled` 带 serde default 且缺省为 `false`，使损坏或旧文档
不会开火无人值守回合；`next_run_at` 用空串表示不调度（manual、禁用、已触发的一次性 `at`）；
`history` 最旧在前、上限 10 条。`RunStatus` 刻意不派生 `Default`："默认运行结果"没有语义。归一化与
`next_run_at` 计算不在本 crate，而在 `ark-schedule`；本 crate 只定义形状与上限常量。

IM 渠道 wire 由 `im.rs` 提供（[IM 渠道接入需求](../requirements/im-channels.md)）：
`ImChannelId`（newtype，序列化为字符串）、`ImChannelKind`、`FeishuDomain`、
`ImCredentials`（写模型，按 kind 判别）、`ImCredentialsView`（脱敏读模型，参照
`ProviderView`）、`ImChannelPolicy`、
`CreateImChannelRequest`/`UpdateImChannelRequest`（载荷对，与 schedules 同构）、
`ImChannelView`、`ImChannelState`/`ImChannelRuntime`/`ImChannelListItem`/
`ImChannelListResponse`、`ImVerifyResponse`、`ImBinding`/`ImBindingListResponse`，以及
`MAX_IM_CHANNELS`(20)、`IM_TITLE_MAX_BYTES`(200)、`DEFAULT_IM_AUTONOMY`("unattended")。
关键形状约定：`UpdateImChannelRequest` 每字段合并语义，凭证密文字段为空/缺省视为保留原值
（与 provider `api_key` 空值回填一致），否则不回显密文的编辑表单会在保存时清空密钥；
`ark_ports::ImChannel.enabled` 缺省 `false`，损坏或旧文档不得自动开长连接；凭证必填校验与归一化在
`ark-im`，本 crate 只定义形状。落盘记录 `ImChannelRecord`（channel + 服务端游标）是端口
类型，居 `ark-ports`，**不登记** ts_export——游标是服务端记账，任何客户端都不可读写。

长期 memory wire 包含 `MemoryEntry`、创建/更新请求、列表和诊断响应。它只表达跨会话可复用的
用户偏好或事实，不包含模型推理、检索排名或自动注入策略；这些后续能力仍属待决。

## 启动请求重试（当前实现）

TurnRequest.request_id 为可选的 UUID。旧客户端省略时沿用原启动语义。仅启动端点按线程与请求 ID 复用接受回执，追加指令不使用该字段。

## 应用页面契约（当前实现）

PageSpec 新增可选 title_en，原有 title 仍为回退标题。apps.rs 定义页面视图、会话、
任务请求、可替换任务快照、来源引用、来源读取请求和正文响应，均由 ts_export 导出。
应用会话和来源 ID 由宿主生成，页面不持有运行时访问令牌。

## 插件版本切换与卸载（当前实现）

[版本切换](../requirements/plugin-upgrade.md)的预览请求复用 `PluginInstallRequest.source_path`。
`plugin_upgrade.rs` 的 `PluginUpgradePreview` 返回插件 ID、当前与目标版本、权限增减、停用状态、
`PluginUpgradeKind`（`upgrade`、`reinstall`、`downgrade`）和 `RunId` 类型的单次票据。
`PluginUpgradeRequest` 只含 `ticket`、`confirm` 和 `accept_permissions`。卸载查询参数
`PluginUninstallOptions.delete_data` 默认 `false`。这些类型随 `ts_export` 导出。

## GitHub 插件中心（当前实现）

`plugin_center.rs` 描述目录、插件状态、预览和确认。`PluginCenterAction` 比本地版本切换多
`install`，首装没有 `current_version`。`PluginCenterRequest` 携带来源提交，确认使用
`PluginCenterConfirm`。二进制资源与 Markdown 直接返回原始字节，分发仓库自己的索引格式由宿主解析。

## Code 工单（当前实现）

`apps.rs` 定义 CodeRunRequest、CodeRunResponse、CodeRunSummary、CodeRunDetail。
仅 CodeRunSummary 可向插件页面投影。宿主请求携带实例、操作、工单标识和决策所用修订号。
详情包含线程、工作区、测试命令、文档及重新授权提示。
