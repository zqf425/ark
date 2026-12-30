# ark-agent 模块设计

## 职责与边界

`ark-agent` 是全进程唯一的模型决策循环。它只依赖 `ark-ports` 定义的模型、工具、事件、
会话和闸门端口；模型调用、文件、网络和持久化实现由 `arkd` 注入。

## 插件页面发起的任务（当前实现）

页面由宿主代开短期任务。`ark-server` 复用同一个 `Reactor` 和 `TurnMachine`，用
`MemoryWriter` 承接事件并在结束后释放。普通文本任务的工具表为空，获准搜索时仅提供
`web_search`。工具目录、沙箱和执行器均受限，`DenyAllGates` 拒绝不可在此任务中进行的交互。
Agent 不认识页面、插件业务或下载文件，不自行请求互联网。

## 回合状态机

回合使用显式状态而非布尔标记：`Preparing`、`AwaitingModel`、`DispatchingTools`、
`AwaitingApproval`、`AwaitingUserInput`、`Compacting`、`Finalizing` 和终态
`Completed`/`Failed`/`Aborted`。`step(state, input) -> Action` 保持纯逻辑，`Reactor`
是唯一把 action 转为 I/O 的位置。

取消由 `CancelToken`（基于 `tokio::sync::watch`，实现随控制原语下沉在 `ark-ports`、由本 crate 根
re-export，刻意不引入 tokio-util 依赖）与 `select!` 完成；
任何退出路径都必须写终态并清理活动注册，不得留下“磁盘记录 running 但任务已丢失”的状态。

gate broker 面（`exec/gate.rs`）包括 `AllowAllGates`、`DenyAllGates` 与 `AutoDenyGates`
（[审批规则需求](../requirements/approval-rules.md) §4）：后者包装任意内层 broker，
无人值守处置为 `deny`（默认）时不注册 gate、立即以结构化原因拒绝，`allow` 时透传内层；
组合根在每个父回合入口选择 broker：`serve` 的显式 User 回合直接使用 `InteractiveGates`；headless、
Scheduled、IM、`AutoContinuation`、`AutoRecovery` 以 `AllowAllGates` 为内层、按该回合当前配置快照
构造 `AutoDenyGates`。子任务的交互审批通过 `ParentTurns` 转交派发者，同一 ID 的请求与
决议也写入父线程。交互回合的租约释放时关闭通道，唤醒并拒绝尚未完成的审批。无人值守子任务沿用
无人值守配置。因此规则表与
`on_unattended` 的改动都从下一回合 Hot 生效。
`prepare_user_input` 恒透传（用户输入不是审批面）。规则拒绝（`SandboxDecision::Deny`）
的调用在 reactor 的 `approval_asks` 阶段就不产生审批 ask——拒绝已是终态，开 gate 等于允许
HTTP 侧批准一条策略表明确拒绝的调用。

## 关键约束

- 子代理不是第二个 agent：它是同一 `Reactor` 驱动的独立 child turn。
- 工具沙箱决策只在派发前计算一次，执行器仅消费不可变结果。
- `request_user_input` 在 settle 阶段即被拦截为 `Action::AskUser`（契约参数 `{"prompt": string}`，
  兼容别名 `question` 仍被接受），不进入分派计划；答案经 `UserInputResolved` 回填为该调用的
  tool result。助手轮次的工具调用使用 `ModelMessage::tool_calls` 结构化字段进入历史，不再渲染进正文文本。
- 预算、工具风暴、并发安全和历史裁剪属于独立 policy/context 模块，不得回流为巨型 reactor。设置/配置层的默认回合预算为最多 1000 步、累计 token 不限（`0`）和最多 1000 次工具调用；组合根将 `max_tokens=0` 转换为 agent 内部的 `u64::MAX`，以避免直接使用 `TurnLimits::default()` 时将首轮判定为耗尽。`max_tool_calls=0` 与 `max_identical_calls=0` 同样表示"不限"——前者不限制单回合工具调用数，后者关闭工具风暴熔断；组合根把它们翻译为 `u32::MAX`，使预算的 `counter >= limit` 与熔断的 `count > limit` 都永不触发（`StormBreaker::new` 只把裸 0 钳到 1，`u32::MAX` sentinel 原样通过）。
- 工具风暴按工具名与规范化参数组成的签名计数；跨轮已执行次数与同一 `DispatchPlan` 内先前出现次数共同计入上限。被抑制调用必须以合成结果配对 `ToolCallStarted`/`ToolCallFinished`，并写入 `ToolStormSuppressed` 事件。重复计数默认覆盖整个回合（`tuning.tool_storm_window_size = 0`）；配置正数窗口时，只统计最近 N 个模型轮次内实际执行过的调用。计数键是 storm key：bash 调用先剥掉命令开头的 `sleep N;` 等待前缀再归一化空白（`ToolCallRequest::storm_key`），其他工具用字节级签名——否则改一个 sleep 时长就能绕过熔断（实测 `sleep 300;git push` → `sleep 590;git push` 循环 60 分钟）。被抑制调用的参数必须写入事件（合成结果携带原始 `arguments`），事后审计要能还原重复的是什么。
- 抑制消息是刹车也是路标：`bash` 的重复调用几乎总是"回合内等后台子代理"的空转（剥掉 sleep 前缀后签名相同正说明这是等待循环），因此 `suppression_message` 对 bash 追加定向出口——"结束回合，完成通知只唤醒之后的回合"——其余工具保持通用文案。只给通用"换方法"建议时，模型不知道正确的替代路径就是它已经在等的那条通知链（实测情节：bash sleep 90/240/300s 被抑制后转用 bash_output 轮询已被逐出的 child id，同一会话内连续发生；完整两情节口径见 modules/ark-tool.md 的 delegate 条目）。
- 回合在模型请求失败（`model_request_failed = true`）终结时，由 ark-server 的恢复调度器自动重试同一请求：退避计划 5s/10s/20s（`recovery::RECOVERY_DELAYS`），尝试次数写进 `turn_started.auto_recovery`；连续模型失败达到 arkd 恢复侧按退避表推导的阈值（`recovery::MAX_CONSECUTIVE_MODEL_FAILURES = RECOVERY_DELAYS.len() + 1`，严格大于尝试预算，不得复用 continuation 的 `RECOVERY_MODEL_FAILURE_STREAK_LIMIT = 2`，否则第一次恢复失败后就会切断 3 次退避）时暂停该线程的自动恢复。自动续跑侧的熔断阈值仍是 `RECOVERY_MODEL_FAILURE_STREAK_LIMIT`。恢复与自动续跑的 Started/Failed 交替属于同一生命周期，不清零失败 streak；只有新用户生命周期（`auto_continuation=false && auto_recovery=0`）或非模型终态才重置。恢复回合在会话流写一条 Notice item 说明自动重试原因；它不为已在历史末尾的同一条用户请求再写 `UserMessage`（由 `arkd` 组合根去重，见 [arkd](arkd.md)），因此模型上下文与用户气泡都不会随重试次数增长。工具/策略类失败与耗尽尝试预算后的失败保持终态，仍需用户介入。
- 工具批的分类来自工具自述的 `ToolConcurrency`（[requirements/parallel-tools.md](../requirements/parallel-tools.md)）：
  `ReadOnly`（不写共享状态）、`Isolated`（每次调用独占进程，如 `bash`、`bash_session`、`delegate_task`）
  与默认的 `Exclusive`。`ParallelPolicy` 消费组合根在建回合时从注册表快照的 `ConcurrencyTable`，
  不再维护硬编码名字白名单——插件/MCP 工具因此也能声明可并行，而未知工具仍按独占处理。
- 同批规则：非 `Exclusive` 且资源不相同时并批；`bash_session` 固定使用 `shell_session` 资源键，共享
  cwd 的调用因此串行，普通 `bash` 没有资源参数、仍可并批。`bash` 只与其他工具“无冲突”，这正是它
  必须显式声明 `Isolated` 才能并批的原因。`write`/`edit` 仍是 `Exclusive`，逐调用独占一批。
- 批内并发默认不设上限；`tuning.max_parallel_tool_calls > 0` 时批内调用被切成顺序 chunk，
  批内并发不超过该值，批间顺序不变。执行器只按计划执行，不再叠加第二层信号量限流。
- 批内结算是流式的（[requirements/parallel-tools-v2](../requirements/parallel-tools-v2-streaming-settlement.md)）：
  每个调用完成即写配对的 `ToolCallFinished`（不等待同批其余调用），事件落盘顺序为完成顺序——store 投影按
  keyed item_id 配对，与 Finished 乱序无关；历史行仍在批末按模型提交顺序一次落盘。执行器以单个转发任务驱动
  批内全部调用，经 `mpsc` 逐条交付（容量 = 批大小，无反压），`run_calls` 是其乱序归并薄包装，双实现不可漂移。
- 取消保留：取消即 `abort` 转发任务（in-flight 工具 future 被 drop，bash 的 `kill_on_drop` 子进程终止语义由此
  保留），随后 drain 通道存量——已到达结算通道的结果按真实内容落盘（真实 duration、无 cancel detail），
  未到达的写 `cancelled before the call completed` 合成行；整批恰好完成时按正常完成收敛。保留结果到达模型的
  路径是"事件 + 历史行落盘 → 下一回合 seed 重放"，`ToolsSettled` 在中断回合不承载它们（interrupt_input 直接收敛）。
  select 是逐 item 形态：每收到一条立即结算，任何已收到的结果都不存放在可被取消丢弃的 future 里。
  spawn 前先查 `is_cancelled`：取消先于批开始时不执行任何工具，但 Started/Finished 配对行仍要落盘。
  转发任务 panic 经 `join` 上浮：剩余未结算调用写 `tool batch task failed: forwarder panicked` 合成失败行并
  `tracing::error` 记录；stream 存活时 `send` 失败静默忽略，stream 的 `Drop` 则 abort 转发任务，确保 journal
  追加失败不会 detach 在途工具。open 表是逐输入 slot 的 `Vec<bool>`：Started 成功后置位，对应 Finished
  成功后清零；补偿只覆盖已有 durable Started 的 slot，不按 call_id 猜测。结算结果携带 slot，重复 call_id
  也各自对应自己的历史行与补偿状态。`converge_pending_calls_on_cancel`（AG-03）不持有 open 表，按
  pending_calls 与历史行差集工作，不受本语义影响。
- 每轮模型可见历史必须已经落盘；每个工具调用必须与终态结果配对。历史修复只按配对合法性裁剪：携带 `tool_calls` 的 assistant 行即使 `content` 为空也必须保留（chat-completions 的标准形态），只有既无文本又无 `tool_calls` 的空行才删除。
- **提示缓存前缀**：`ModelSeed.messages` 只放回合内字节稳定的内容（静态前缀、项目指令、重放历史），
  每回合变化的动态上下文走 `ModelSeed.dynamic_tail`，由 reactor 追加在**每个请求的最后**（history →
  staged steering → dynamic tail）。原因是 provider 的前缀缓存只能复用"上一次请求已经出现过的前缀"：
  动态行若夹在历史与本回合用户消息之间，下一回合的请求会在该位置与上一回合最后一次请求分叉，
  分叉之后的整段历史都要重新读取；放到最后则上一回合的请求几乎整体成为新请求的前缀。代价是
  动态尾部自身每轮都要重读一次，因此它必须保持小体量（会话常量级的大块内容留在 `messages` 里）。
  后台子代理在父回合运行期间完成时，`NoticeQueue` 的条目也在轮次边界暂存并追加在 `staged steering`
  之后、dynamic tail 之前，以 `ModelRole::System` 进入下一次请求；只有该轮被模型消费才写 `Notice`
  item 并累计 `delivered_notifications` 供确认，取消/失败则整条 restore 回队列。
  `dynamic_tail` 不参与折叠，但计入压缩的固定预算（`fixed_request`）。
- **工具结果只有一个模型可见投影**：`context::project_tool_output` 是纯函数，当前回合
  （`append_tool_history`）与跨回合重放（`context::replay::model_history`）都调用它，二者读同一份
  已持久化输出，因此字节一致。预算 16 KiB，超限时按 UTF-8 边界保留头部 75%、尾部 25%，并写入
  `tool_output item_id=<id> bytes=<full> omitted=<n>` receipt 与 `read_tool_output` 重取提示
  （`project_tool_output_with_ref`）；尾部通常是退出码、stderr 汇总与 JSON 收尾，比只留头部更有
  诊断价值。完整 output 仍由 store 原样持久化，模型按 receipt 的 item id 分页取回省略区间。
- **重放必须重建活回合发出的 assistant 行**：同一模型轮次发出的多个工具调用在活回合是一条 assistant
  行加多条结果，`ToolPayload.round` 记录该轮次，`ToolPayload.round_index` 记录模型响应数组中的原始
  位置，重放按 `(turn_id, round)` 分组并按 `round_index` 排序重建同一条 assistant 行；旧日志没有
  这些字段时保持历史的一调用一行形态。`request_user_input` 被拦截后把调用身份写在自己的 user-input
  item 上（同一条卡片），重放同样从该 item 取回调用，因此一个 live round 不会重放成两条 assistant 行。
  缺少这一步时，下一回合的请求会在并行调用或派发重排处与上一回合分叉，缓存前缀同样被截断。
- 压缩先分离动态保护 system 消息、可折叠对话和最近尾部：最新 generated checkpoint 之前的全部
  非 generated system 行、其后的全部普通 system 行均保持原样，旧 checkpoint 进入摘要来源，
  旧计划 restate 不重复保留。项目指令、skill、memory、委派策略和完成收件箱因而不会被折叠，
  也不进入 prompt-cache 静态前缀。最新 checkpoint 是重摘要边界，链式吸收只处理其后新增的原始消息，
  同一失败证据不会因连续压缩重复计数。
- checkpoint 由用户请求、结构化事实、失败证据、typed 工具证据和标识符组成。工具证据保留工具名、
  `path`/`file`/`command`/`query`/`url`/`pattern`/`cwd` 标量参数；JSON 对象提取状态/计数/路径等摘要，
  JSON 数组保留条数与首元素摘要（只解析不超过 64 KiB 的载荷），测试输出保留汇总行，diff 保留文件与 hunk 头，
  普通文本保留首尾行。是否算失败结果只看首个非空行：成功的搜索/读取结果常引用以 `error` 开头的源码行，
  按任意行判定会把这类证据整条丢掉。首行是诊断的结果只进入失败证据，避免重复。
  成功工具结果一旦退出保留尾部，就不再复制完整输出，而是外化为这些有界证据，原事件仍保留在权威日志中。
  超长单行用户请求与失败诊断均按有界头尾保留并标记截断，不再整条丢弃；失败行的去重键也使用同一稳定截断形式，
  保证原始日志行与旧 checkpoint 吸收后仍能归并计数。
  私有模块 `context/checkpoint/failure_merge.rs` 统一生成失败匹配键并维护重复计数。
  `ContextCheckpoint` 负责选择待归并的证据、区分已解决和未解决的失败，并按预算渲染。
- 渐进式微压缩只在预算装不下请求的尾部时执行，且在 checkpoint 提取之后：超过 512 字符的过期成功工具结果
  保留有界头尾并标注原文仍在事件日志，最近 3 条工具结果和全部失败结果保持原文。它必须晚于 checkpoint 提取，
  否则保留尾部指纹会失配（同一失败证据被重新计数），typed 证据也会摘要到截断标记而不是原始输出。
  它只改模型可见历史，不拆散 tool call/result，也不写第二条真源；压缩始终落持久 checkpoint 边界，
  不存在只微压缩不留边界的路径。
- 折叠区内旧 checkpoint 的六个段整体吸收进新 checkpoint（`[user requests]` 保真迁移、结构化行归入
  goals、未解决/已解决失败分段保留、段标题与账目行不再重排）——纯文本用户请求不匹配任何结构化前缀，不链式继承则第二次压缩会
  静默丢掉最早的目标请求。checkpoint 必须摘要当前保留尾部，因为下一回合只从持久边界之后重放；
  渲染同时记录 `[retained tail already summarized: N; fingerprint: …]`。当前 reactor 在内存中保留
  非 system 尾部条数和指纹，只有本回合再次折叠且两者均匹配时才跳过原尾部。
  持久边界写在原尾部之后，手动压缩和新回合从边界后开始计入全部新消息，即使内容完全相同。吸收必须
  幂等且不 bump 计数：手动 `/compact` 每次重读全部 items，重复吸收同一条失败证据不得虚增复发次数。
  预算截断的优先级为用户请求 → 结构化事实 → 未解决失败证据 → 工具证据 → 标识符 → 已解决历史失败：
  标识符是可达碎片，最先被裁；截断渲染为每段重放段标题，保证后续代仍能正确吸收。结构化事实、失败、
  工具证据和标识符均按最近优先保留；用户请求段超配额时保最旧 6 条与最新若干条，中段以
  `[N middle user requests folded]` 显式声明丢弃。失败证据只收真实诊断行：词边界匹配（`failed:` 接受、
  `failedValue` 拒绝）叠加代码形态拒绝（序列化 JS 行以 `,`/`;` 结尾且冒号后是标识符/字面量，如
  `failed: null,`、`Failure: null,`；尾分号/`instanceof`/裸 ` => `；rustc 的反引号签名诊断保留），
  数字变体仅在计数语境归并（数字 run 前最近 token 以 `count`/`actual`/`got`/`expected`/`实际`
  等**后缀**匹配，组合词 `actionCount` 同样触发；错误码 `A3/A4`、HTTP `401/500`、路径版本
  `v2/v3` 等语义数字保持独立），归并计数以 ` (repeated xN)` 后缀呈现（字面 `[xN]` 数据不受影响）。
  并受 `context_limit_tokens` 约束。后续压缩会替换已有 checkpoint，不会把它当作稳定 system 前缀累积。
  预算不足时 checkpoint 明示已裁剪，且只在 UTF-8 字符边界裁剪；`compaction_completed` 复用
  `removed_items` 报告折叠消息数，并报告 checkpoint 字符数、压缩前后估算、最近实际 prompt token、
  token 校准系数和微压缩工具结果数量。
- 计划行不再进入被折叠的历史：`apps/arkd` 的 `plan_seed_message` 把它放进 `ModelSeed.dynamic_tail`，
  每回合从事件流重建并追加在请求末尾，因此当前实现不会把计划行当作 checkpoint 来源；旧回合日志里
  残留的 `[thread plan - current objective and progress]` 行仍按下述规则参与提取。折叠区若含旧计划行，
  `compact_history` 会把 `checkpoint.plan_restate()` 作为尾部 system 消息。
  计划重述从**整个** entries 过滤后按 `MAX_PLAN_LINES` 截独立配额，最新目标行最先输出，状态变体与前后
  目标按标题**后出现者胜**，标题剥离使用精确 marker 前缀；先剔除 `PLAN_RESTATE_PREFIX` 标记的旧
  restate，该标记不匹配 seed 标题。这是纯内存行为，不落 journal。
  “尾部近因”是适配器相对的：OpenAI chat/responses 族保留为最后一条消息，Anthropic 族会把 system
  行提升进顶层 `system` 字段。已知限制：来自项目指令或工具输出的任意 markdown checkbox 行也会被识别
  为计划行；按来源过滤需行级来源标记，留待独立需求评估。
- 每个成功模型请求在写入正 `prompt_tokens` 的 `usage` 后追加 `context_usage` 诊断事件：同一
  `TokenEstimator` 把完整请求拆成 system、tools、messages、other 四个互斥桶，总和等于压缩门禁使用的
  `estimated_prompt_tokens`。tools 包含 schema、调用参数与结果；system 包含技能、checkpoint、项目指令、
  memory 与计划；other 包含图片和请求 framing。reasoning 只用于渲染、不进入后续请求，因此不占桶。
  这些数值是估算构成，不是供应商分项计费；前端不得再从渲染行字符数推算 token 占比。
- 压缩判定使用唯一估算器 `TokenEstimator`，它必须计入 `tool_calls` 的 `call_id`/`name`/`arguments`
  与每条消息的图片部分（按固定 `IMAGE_PART_TOKENS` 计，不按 base64 长度计——视觉模型按几何计费）：
  编码会话的体积主要来自工具参数（一次 `write` 携带整个文件、一次 `bash` 携带整个脚本），只计 `content`
  会使估算约为真实值的一半，阈值永远达不到而 provider 早已逼近窗口上限。估算器携带回合内校准倍率：
  每轮直接取 `实际 prompt_tokens / 估算值`（估算值已含当前倍率），忽略小于 1024 token 的样本，倍率钳制在
  `0.25..=4.0`；不做指数平滑——启发式误差是系统性的而非随机的，一次大 prompt 读数即可定标，平滑只会让
  两三轮的回合永远收敛不到实测值。provider 明确返回上下文超限错误时，倍率至少抬到"估算达到触发阈值"，
  因为被拒请求的真实体积下界就是窗口本身；倍率钳制抬不到阈值时（低估超过 4 倍）直接把门禁估算钉在
  阈值上，被拒过的前缀不能继续按"未超限"判定。校准只影响后续请求，不回写 provider 配置。
- 压缩检查发生在**每个**模型轮次之前，不只在 `Preparing`：`step` 的 `compact_or_call` 是唯一入口，
  `begin`、`after_tools`、`after_user_input`、`after_compaction` 都经它决定先折叠还是调用模型
  （`gate_resolved` 只派发工具，其结果回到 `after_tools` 时同样过这道门）。
  回合内工具循环会持续增长前缀，只在回合开始检查会让单个回合在阈值之上继续增长。
  `dispatch` 在本轮结果进入历史后重新估算 `prompt_estimate`，否则 `ToolsSettled` 上的判定
  会滞后一轮（用的是本轮输出产生之前的数字）；`ask_user` 的答案进入历史后同样重估。
  判定用 `>=`：配置值本身就是触发点。
- `max_compactions` 只约束**未能把前缀压回阈值以下**的压缩（无可折叠项，或保留尾部本身就超阈值），
  用于阻断死循环；压回阈值以下的压缩不计入，因此长回合可以随自身增长反复折叠，不会在阈值处被预算判死。
  provider 明确返回上下文超限时，每回合最多强制压缩重试一次。成功折叠不重置该标记。
  渲染 checkpoint 前先为末条消息及其完整工具调用组预留空间。工具失败时实时与重放投影均在输出前
  写入独立失败标记和最多 512 字节的 detail，整个投影仍受工具输出上限约束，原始事件保持不变。
  同一回合再次收到窗口拒绝或压缩预算耗尽后按
  `TurnOutcome::failed`（`model_request_failed = false`）终结：窗口拒绝不是网关抖动，重发同一前缀只会
  再压一次历史，自动恢复不得为它重开回合。
- 超限判定只认点名窗口的措辞（`context length`/`maximum context`/`context window`/`context limit`/
  `上下文长度|窗口|上限` 与 `prompt is too long`）；`too many tokens`、`reduce the length`、`输入长度`
  这类只谈体积的措辞必须与 context/上下文共现才算，429、rate limit、TPM 与 quota 一律不算——为它们
  折叠历史是不可逆的损失且毫无收益。
- 实际请求、完整估算与压缩规划共用请求尾部构造。估算时借用历史并复用工具 schema 成本。
  固定开销包括静态 system 前缀、动态保护上下文、
  工具 schema、待发送的追加指令与子任务结果。checkpoint、计划重述、最近尾部、消息/请求 framing
  和 1024 token 安全余量都计入同一阈值，规划不会确认或消费子任务结果。
- 已有生成的 checkpoint 且其后仅有一条新请求或没有对话行时，允许收紧旧摘要。新请求在内存中
  原样保留，持久摘要继续包含它。此时可移除零条对话行，仍要写入更短的有效边界。
  若移除零条后仍超限，直接以 `ContextExhausted` 终止，避免重复尝试相同输入。
  未生成新 checkpoint 时，请求保持原样，预算门禁保留供应商拒绝时确定的下限。
  `compaction_completed` 仍记录相同的前后本地估算和零摘要字符，供诊断本次无进展的尝试。
- 预算不足以保留有效内容或原始与最新的用户请求时，保留现有边界。裁剪时先为这两条有界请求和
  候选事实中的最新目标、约束预留空间，再按原优先级和顺序填充其他行。
- 最近尾部同时受 `keep_recent_messages` 与剩余 token 预算约束，在预算内选择最大合法后缀；不能以
  孤立 `Tool` 结果开头。按倒序累计到请求条数并补齐调用组，超预算时保留最近的完整后缀。
  仅在微压缩实际改动内容时重算尾部。若连合法最小尾部与 checkpoint 都无法装下，
  不生成空边界，交由预算状态机返回 `ContextExhausted`。
- 压缩切分点按 call/result 配对回退：若 `keep_recent` 落在 `tool` 行上，切分点前移到最后一条
  非 `tool` 行，保证保留尾部不会出现「没有声明者」的孤儿 tool result（provider 会拒收）；
  整段可折叠区只有一组调用时报告 `removed_items = 0`，不落空边界。
- 每个批次在执行器启动前持久化全部 `ToolCallStarted` 已校验参数，`ToolCallFinished` 持久化受工具上限限制的输出和 detail；这既是
  会话重放资料，也是服务端 Changes/File/Terminal 投影的唯一来源，不能由 web 解析自由文本补造。
- 同一回合的正文 delta 与 reasoning delta 使用各自稳定的 item ID；两类内容不得合并为同一个渲染条目，
  以保证默认折叠的 reasoning 不会遮蔽用户可见正文。
- 每个模型轮次创建的正文和 reasoning 条目在该轮结算时写入最终文本并完成；失败、取消和其它回合终态也会完成仍打开的条目，工具循环的下一轮使用新的 item ID。正文条目以 provider 最终响应文本为权威：即使已流式输出过 delta，完成条目也替换为最终文本；provider 不输出 delta 但最终文本非空时，仍创建并完成正文条目。
- checkpoint 的用户请求、结构化事实和标识符去重使用伴随 `Vec` 的 `HashSet`。
  单行标识符只提取一次，多行非工具消息保留跨行引号配对。失败诊断用规范化键索引
  有序行，跨消息累加实际出现次数，吸收已生成的摘要不重复计数。按工具签名维护未解决诊断的归属，
  只有最后一个相关签名成功后，才把该诊断归入已解决记录。
- 工具批次在任何执行器启动前持久化全部 `ToolCallStarted`。若后续 Started/Finished 追加失败，reactor 只对已经 durable 的 Started 调用尽力补写配对 Finished，避免重放留下永久孤儿；补偿失败保留原始存储错误。
- reactor 在回合开始时从注入的 `ModelClient` 取 `provider:model` 快照（`model_label_of`），盖在开场的
  `UserMessage` item 与 steer 补写的用户 item 上（`ThreadItem.model`）：标签是回合时快照，模型切换只影响
  下一回合，回放后 UI 才能与 live 流一致地显示"这条消息发给了哪个模型"。
- 每轮模型调用在 `pump()` 内实测墙钟耗时（连接 + 流式全程），随该轮结算的 usage 事件写入
  `Usage.duration_ms`——它只覆盖模型调用本身，不含工具执行；取消/失败的轮次没有 usage 事件，也就没有
  耗时。服务端 llm-rounds 投影与 web 会话统计条都只汇总这个实测值，渲染层从不自行计时。
- 新回合须从权威线程项恢复此前的 user/assistant 对话，并在回合启动时持久化当前用户消息；reasoning 不进入
  后续模型历史。会话级工作空间、模型和权限覆盖只在创建新回合时读取，运行中回合保留其创建快照。
- parent steer 的有界 `SteerQueue` 由 server registry 创建并由 `arkd` 注入同一个 reactor；reactor 只在
  轮次边界 drain：先把 steer 文本写入用户历史（并落一条 `UserMessage` item），随后才写 `turn_steered`
  事件——journal 不能声称一条模型尚未见到的更正。steer 落在最后一个模型轮内时（无工具调用的 settle 直接
  终结回合，队列不再有 drain 机会），reactor 在 `Finish(Completed)` 前把待投递更正补 drain 并转入一个
  零批次 dispatch，驱动下一个轮次消费该文本；该补投以「未取消且预算仍 Allow」为前提，取消或预算不可
  负担时不补投、不写账，终态沿用本次 Finish（journal 不声称模型未收到的更正）。队列条目是
  `SteerEntry { text, attachment_ids }`：steer 可引用附件（路由已按线程授权），reactor 在轮次边界把每条
  steer 暂存为独立的文本、图片与投递结果，并在进入模型调用前重新经过上下文 gate；组合根注入的同步
  resolver 只解析一次，同时返回 `ModelImage` 与 `TurnAttachmentOutcome`，结果随补写的 `UserMessage` item
  持久化。同一回合的初始种子与所有 steer 共享 20 MiB 图片预算，后到的 steer 不能重置预算，也不能串用
  前一条 steer 的图片。取消一轮时整条目 restore，附件与文本不拆散。agent 自身不接触文件系统。
- `model_history_with_user_index` 在重放时按用户条目 ID 定位原请求，返回其模型消息下标。
  空文本和最新检查点之前的条目无下标，恢复附件不能改写后续同文 steer。
- 回合内注入的子任务结果在成功模型轮持久化为 Notice，并进入当前回合的 system 历史。
  调用工具后的模型轮保留结果，失败或中断的轮次归还暂存通知。普通 Notice 不跨回合重放。
- 子代理完成 inbox 从父线程权威事件投影为带标记的 system source，而非用户消息；按稳定通知 ID 去重，
  跳过已确认项，并且每个父回合最多交付 8 条、每条最多 1,200 UTF-8 字节，避免完成风暴突破上下文
  预算。同一条通知最多自动投递 2 次（`MAX_AUTO_DELIVERY_ATTEMPTS`），超限后只在用户显式回合投递；
  重复 `child_completed` 不重置已有 attempts，自动恢复也不开启新生命周期。模型请求连续失败达到熔断阈值时暂停自动续跑，避免在 provider 故障时烧空预算。
- 每个实际启动的回合（含自动续跑）必须在父线程事件日志中留下 `turn_started` 与一条终态记录。
  reactor 覆盖不到的退出路径（panic、任务被丢弃、`prepare()` 之前的 runner 错误）由 server supervisor
  补齐：缺起始记录则先补写（保留 `auto_continuation`、`auto_recovery` 及附件 ID），已有终态则不再重复写入。

## 待审计划：token 归因与输出投影

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划把 `ModelSeed` 改为带 origin 的
typed sections，由 agent 在逻辑模型调用前持久化 request id、实际 round、分段估算与调用时 provider/model；
retry、`Usage`、模型失败/取消按 request id 关联，失败请求不补零用量。当前回合与跨回合重放共用工具输出
投影、按 item id 的范围重取（`read_tool_output`）以及轮内调用身份（`round` / `round_index`）已经实现；
每次调用的唯一 `ItemId`、完整 output 的 2,000 token 工具感知投影与预算账本尚未实现。动态 system 选择与
现有确定性压缩共用一份预算账本，强制超限走 `ContextExhausted`；不引入总结模型，也不删除权威历史。
上述其余能力尚未实现。

## 验证

状态迁移和 policy 均应脱离 I/O 单测；取消、审批、工具失败、模型流失败和持久化失败须覆盖
收敛到终态的路径。reactor 的内联单测宿主在 `service/reactor/tests/reactor_stream_tests.rs`
（经 `#[path]` 挂回 `reactor.rs` 的 `tests` 模块），gate 与回归套件同目录并列；PendingGates 及其后的
AG-03 以上回归住在 `reactor_descendant_tests.rs`，作为回归模块的 descendant 经 `use super::*` 复用
私有 doubles；`reactor.rs` 与测试文件分别遵守单文件行数上限。

## 当前实现 · 回合输入边界

恢复链判定与重放由 context/recovery.rs 负责。由生命周期事件确认回答，按开场条目 ID 复用已重新授权的附件。压缩后只在模型历史中补回开场消息，保留后续 steer。

## Code 工单（当前实现）

具备 code.session 的用户授权工单由宿主按角色构造独立 Reactor。工具表只含受限的项目与交付物读取。
角色协议、审批、执行命令和文件变更都由宿主负责，模型循环继续使用同一 TurnMachine。
