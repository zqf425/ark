# ark-server 模块设计

## 职责与边界

`ark-server` 是 HTTP/SSE transport adapter：路由、鉴权、中间件、请求解包、SSE 编码和优雅停机。
业务决策委派给注入的 agent、store、配置、provider、skill 与工作区服务；handler 不得直接写业务分支。

`AppState::new` 默认让 `config_dir` 等于 `data_dir`，保持测试和其他调用方兼容；生产组合根通过
`with_config_dir` 注入 `<root>/config`。运行时配置和子代理配置的保存 handler 都使用该字段，确保
保存路径与 arkd 启动加载的 `<root>/config/config.json` 一致。

`AppState.version` 由组合根注入产品版本。`/health`、运行时信息和 IM 传输层都使用该值。
渠道启动、重连和手动校验时，服务端将版本传给 `ark_im::build_transport`，无需向调用方新增参数。

## 插件任务内部执行（当前实现）

`service::plugin_agent::run` 接收宿主确认过的搜索权限、提示词和初始检索词。每次调用产生临时
线程及回合标识，使用内存事件，不读取 Code 历史、项目指令、技能、记忆、附件或工作区。限时 90 秒，
退出服务和任务取消均终止等待。在现有配置预算上再收紧至最多 4 个模型轮次、累计 24,000 token
预算、每次请求最多 2,048 输出 token、3 次串行查询，聚合最多 24 个去重来源。进度按阶段回调。

候选由宿主保存实际搜索返回的 URL 和标题，模型生成的链接不能获得下载授权。模型缺席或未查得
来源且仍有检索预算时，只使用调用方提交的初始检索词兜底，返回空摘要和真实来源。搜索无可用
来源时失败。纯文本任务无模型时返回 `runtime_unavailable`，禁用搜索及其兜底。

## SSE 与生命周期

- `GET /v1/mcp-info` 是原子能力的自描述发现文档（[mcp-server-surface 需求](../requirements/mcp-server-surface.md)）：
  静态工具目录（`service/mcp_tools.rs`，每个工具带 name/description/inputSchema/http.method+http.path）
  经 `service/mcp_info.rs` 组装，`auth.required` 反映运行时是否配置了 token。它挂在免鉴权 open 路由组
  （与 `/health` 同层）——调用方必须先读到文档才知道如何鉴权。schema 只写路径参数与关键请求体字段，
  契约 DTO 建模的请求体引用类型名而非逐字段抄写（`ark-contract` 是唯一真源）；ark-server 路由
  内部定义的个别请求体（如 `UpsertProviderBody`）如实标注为 server 本地类型，不指向契约生成物。
  `api/routes.rs` 将方法、路径、处理函数和发现策略放在同一条声明中。HTTP 发现接口只保留
  `Listed` 的同名同方法同路径项。明确排除和待审项均保留原因，不改变鉴权或路由可用性。
  单测双向核对路由与原始说明，集成测试逐项拒绝路由级空 404 和错误方法 405，保留业务 404。
- provider 读取分为两个受保护出口：`GET /v1/runtime/providers` 返回脱敏 `ProviderView`；
  `GET /v1/runtime/providers/{id}` 为设置编辑返回完整 `ProviderEntry`，包括已存 API key。两者都位于
  protected router，配置 bearer token 时必须认证；未配置 token 时依赖仅监听 loopback 的本地授权边界。
  该边界不隔离不可信本地进程，完整条目不得进入列表、诊断、日志或错误。
- 受保护的 `POST /v1/runtime/default-speech-model` 接收 `SpeechModelSelection` 或 JSON 空值，
  更新默认语音模型或恢复系统听写，返回脱敏的 `ProviderListResponse`。
  `GET /v1/runtime/speech-provider` 供桌面宿主读取当前解析的语音连接，返回空值或含密钥的
  `SpeechProvider`，设置 `Cache-Control: no-store`。已解析的转写协议及允许的认证头只通过该受保护接口提供给桌面，禁止在列表、默认选择响应或日志中返回凭据。
  两个接口均不注册 MCP 工具，不传输音频。
- `GET /v1/runtime/providers/context-window`（handler `providers_context_window`）是会话上下文环的
  取数端点：查询键 `provider_id`/`model` 均可省略（省略即默认供应商 + pin/存储模型），返回
  `ProviderContextWindow`（生效模型 id + 窗口 + 压缩阈值）；provider 完全不可用时 404，渲染层据此
  隐藏水位。MCP 目录以 `provider_context_window` 同步暴露。
- SSE 订阅调用 `SessionStore::subscribe`，取得同一临界区内的 backlog、水位和 live receiver。
- 首帧：`GET /v1/threads/{id}/events` 在 backlog 为空时立即发送一个 `heartbeat` 控制帧，`seq` 取该次订阅的
  watermark。它不新增 wire 类型，也不写入 store：既不能声称 writer 尚未发放的序号，也不能让重连的
  `since_seq` 跳过事件。backlog 非空时不发送该帧，因为首个回放事件已经产生字节，且该帧会与回放末条
  重复同一个 `seq`。因此正文是否产生首字节不再由 keep-alive 间隔决定。
- 连接有界；慢客户端断开后从最后 `seq` 重连，绝不阻塞线程 writer。SSE 在订阅前检查
  shutdown，pump 在 backlog send、live recv、idle timeout 与 channel send 等所有等待点优先响应
  shutdown；Ctrl-C 经 `request_shutdown(SHUTDOWN_CANCEL_REASON)` 通知同一收敛流程，真实 listener
  集成测试覆盖在线 SSE 在桌面宿主 12 秒强杀预算内返回并 drain。
- `GET /v1/threads/{id}/turns/{turn_id}` 必须校验 `TurnSummary.thread_id` 与路径 `{id}` 一致，
  不一致按 404 处理（与 steer、child-run 单路由的归属校验一致）；turn id 不是跨线程可读的全局句柄。
- steer 与回合起点共用同一 `TurnRequest` 信封与同一附件授权裁决：`enqueue_steering` 前先
  `authorize_turn_attachments`（按本线程关联事件，未关联统一 404），id 随文本进入同一条
  `SteerEntry`，不存在第二条附件通道。reactor 停止 stage 之后、`finish_parent_turn` 复查
  durable inbox 之前立刻停止接受 steer/notice，此后 `/steer` 返回 409，不再 202 入队；
  晚到的 `child_completed` 因此走持久 inbox 与自动续跑，而不会注入已结束的回合。槽位仍保留到
  hooks 结束才写 `ended_at`。队列里尚未被模型消费的更正写成 Notice
  （`ItemMarker::UndeliveredSteering`，正文为原文），不写 `turn_steered`，避免 journal 声称模型已看到。
  runner 在 `prepare` 之前失败时，监督器在 hooks 与终态落盘之前先补 `turn_started`，再按启动时的
  用户文本补写缺失的 `UserMessage`（含附件 outcomes），保证持久顺序为
  `TurnStarted` → `UserMessage` → 终态，避免 202 清草稿后原文从画布消失。
  正常回合与补偿路径共用一次交互事件回放。已有终态仍执行观察钩子，只有未闭合回合才补终态。
  补写起点保留原恢复尝试号、自动续跑标志和已授权附件 ID，恢复回合不补写第二条原始请求。
- 中断只在 `cancel_active` 命中目标活动回合后取消该回合的子任务。已结束回合返回 404，
  保留原有的最新回合唤醒抑制规则，后台任务继续运行。HTTP 手动续跑使用独立的执行控制 ID，
  父回合中断不影响该次手动续跑；仍可通过 child ID 直接停止。
- `workspace_gate` 是全进程串行启动与线程删除提交门，锁内只做注册表变更、单线程元数据读写与
  删除提交，不得 await 模型/工具等长耗时动作或全量事件回放。附件授权
  （`authorize_turn_attachments`，只读取关联事件）与 pre-start hook 在取锁前完成。
  `service/turns/admission.rs` 的 `Reservation` 在门内复核停机、epoch、目标唤醒或自动续跑代次，
  再经 `try_reserve` 取得槽位。预留立即阻止同线程竞争、删除、回退、压缩和工作区切换，也受取消
  及停机控制。详情和按 ID 查询只暴露已交接的回合。预留期间不接收 steer 或子任务通知，
  通知仍由持久收件箱负责。交接在注册表锁内复核归属、取消和停机状态，再开放输入并同步启动
  监督任务，中间无异步等待。显式注册同时清除旧的续跑抑制，避免锁外检查期间的新中断被清除。
  线程存在性检查、目标持久化及标题命名在门外完成。预留期间删除与 rewind 均冲突。检查失败、
  future 取消或异常退出时，预留句柄仅释放自己持有的线程与回合，按原状态恢复续跑抑制并唤醒等待者。
  交接给监督任务后由监督任务负责写终态并释放槽位。含 `runtime` 的
  `PATCH /v1/threads/{id}` 只把 runtime 的读取、合并与写回保留在 gate 内（bulk-delete 的有效
  workspace 复核依赖它），标题改名/事件追加与归档写入都不占该 gate，归档后的 continuation 排程也在
  释放 guard 之后。
- 手动 `/compact` 在 gate 内通过 `TurnRegistry::reserve_compaction` 预留线程压缩位，活动回合或已有
  压缩预留时返回 `Conflict`；预留同时阻止新回合与第二次压缩，随后释放 gate，全量历史读取、checkpoint
  生成和持久 Notice 写入均在磁盘 I/O 期间不持 gate。RAII 守卫在成功、错误和取消路径都释放预留。
  手动路径复用 `ark_agent::model_history` 与 checkpoint 提取规则，按 `ProviderService::context_window_for`
  返回的当前模型压缩阈值扣除 1024 token 安全余量。没有可用模型时按共享默认窗口计算。
  无可用事实或预算容不下最小有效摘要时返回 `ValidationError`，不写 Notice，不推进回放边界。
  下一回合的完整请求预算仍由自动压缩按实际工具 schema 和动态 seed 计算。
- `/v1/shutdown`、Ctrl-C 和任务 panic 走同一收敛流程：先阻止新的 completion wakeup，再取消待调度
  continuation 与活动回合，等待有限时间、落终态并清理 registry。终态补偿的日志回放、缺失
  `turn_started` 的补写和终态追加都必须成功；任一写入失败时不得计数完成或调度后续动作，且停机期间
  不得释放 `TurnRegistry` entry（drain 必须把未持久化终态报告为未收敛）。运行期（非停机）同一失败
  则释放槽位：worker 已返回，继续占位只会让该线程的启动与删除恒定 409 直到进程重启，而 durable 日志
  的判定不受槽位影响（其最新 lifecycle 事件仍是 `turn_started`，列表 busy 标记与批量删除按日志判定，
  直到下一个回合的 lifecycle 覆盖它）。drain 超时后仍有活动 turn/child 时返回 `runtime_unavailable`，由
  `AppHandle::serve` 向上传播，不能把未持久化终态报告为已收敛。HTTP 入口返回 202，表示停机已受理而非
  进程已退出；`service::serve::DRAIN_TIMEOUT` 当前为 10 秒。桌面宿主据此等待最多 12 秒；超时会强杀
  子进程及其专属进程组，子进程提前退出也会清理该组残余后代（见 [ark-desktop](ark-desktop.md)）。
- 后台 child 的持久 `child_completed` 成功写入后先尝试 `deliver_child_notice_now`：若该线程正在运行
  父回合，则把最新一条尚未被该回合 `seen` 的未确认结果注入 `NoticeQueue` 并取消待调度 continuation，使结果就近进入
  当前回合的下一次模型调用；无活动回合或队列饱和时仍走下面的 continuation supervisor。
- 后台 child 的持久 `child_completed` 成功写入后会唤醒 per-thread continuation supervisor。
  `subagents.auto_continue` 默认开启；仅当它与 `subagents.enabled` 同时开启时，同一父线程 250 ms 内的
  通知共享一个可取消 debounce，关闭任一开关会立即取消待调度 continuation。默认开启会使后台完成产生
  额外父模型调用用于汇总，显式关闭才回到仅通知模式。
  活动回合即时注入也遵循同一策略，在读取收件箱前和入队前复核，关闭时保留未确认通知；注入还遵守每回合 8 条与自动投递次数上限。
  自动续跑按 `replay_auto_delivery_events` 判断待投递项。reactor 返回后槽位停止接受
  notice 注入，迟到的 `child_completed` 改走 continuation，不再 202 进无人消费的队列。
  活动回合与手动压缩共用注册忙碌判断，
  压缩期间保留待处理的唤醒，在门内复查遇到占用时延迟重试。
  `turn.pre_start` 钩子在取 `workspace_gate` 之前调用（回调可能回打受保护路由，持 gate await 会自死锁）；
  钩子拒绝则该自动续跑不排程。取 gate 后复核 active turn、归档/删除、shutdown、配置和未确认 inbox。中断、删除、
  归档会取消并抑制迟到 wakeup；下一次显式用户回合或取消归档解除抑制，中断抑制还会从父线程持久终态
  跨重启恢复（启动修复合成的 abort 除外）。每批最多消费 8 条；仅当前批全部确认成功且仍有待消费项时
  调度下一批，确认失败不会自行循环。自动作业仍调用注入的普通 `TurnRunner`，不会绕过 reactor、gate
  或 sandbox，也不会写入伪用户消息。
- 策略关闭时的唤醒是**可观测**的：`auto_continue_block` 区分 `automatic_followups_disabled`
  （一次性 `arkd run`）、`subagents_disabled` 与 `auto_continue_disabled` 三种原因。命中任一原因时，
  `schedule_with_delay` 与策略扫描都不再静默返回，而是只在该线程确有未确认通知时打一条 `INFO`
  （唤醒路径按线程一行，启动/配置应用的全量扫描只汇总一行 `threads`/`notifications`）；已归档线程不计入。
  上报只读取不消费，通知仍在持久 inbox 里等下一次显式用户回合，因此"关闭开关"与"supervisor 丢事件"
  在日志上可区分。inbox 为空时不打日志，避免每个普通回合结束都留下噪声。
- 回合因模型请求失败（`model_request_failed`，网关抖动/断流/流超时）终结时，`service::recovery`
  调度自动恢复：以同一请求文本（`TurnSource::AutoRecovery`）重开回合，退避 5s/10s/20s，最多 3 次；
  上下文窗口拒绝（`ark-agent` 在压缩预算耗尽后以 `model_request_failed = false` 终结）不属于模型请求
  失败，不进入自动恢复——重发同一前缀只会再压一次历史。
  失败回合的 lifecycle epoch 由 supervisor 在释放槽位前持有并传入恢复任务，退避后及 `workspace_gate`
  注册临界区内再次核对；期间任何新回合都会使旧恢复以 `conflict` 失效，不能越过用户的新输入继续执行。失败回合已授权的附件 id
  随恢复作业保留，并在注册前重新经过 `authorize_turn_attachments`，不能凭旧授权直接复用。
  尝试号写入 `turn_started.auto_recovery`，恢复回合先写一条 Notice 说明自动重试原因。恢复是**续跑**
  而非新请求：`arkd` 从恢复链的起始回合定位第一条用户消息，按条目 ID 投影。
  原消息仍在持久历史且其后没有 Assistant 完成回复时不再重复 `push_user_message`（Tool 行不阻止抑制，见 [arkd](arkd.md)），
  因此一个用户请求在会话流里只有一条用户气泡，恢复只追加 Notice 与 Error 行。连续模型失败达
  `MAX_CONSECUTIVE_MODEL_FAILURES = RECOVERY_DELAYS.len() + 1`（恢复侧自有阈值，**不**复用
  continuation 的 `RECOVERY_MODEL_FAILURE_STREAK_LIMIT = 2`）即暂停该线程恢复；该阈值必须严格大于
  尝试预算，因为 trailing streak 把开场的那次用户回合失败也算在内，阈值落在预算以内就会在第一次恢复
  失败后切断文档承诺的 3 次退避（2026-12-18 实测：阈值为 2 时 streak=2「用户回合失败 + 尝试 1 失败」
  即触发暂停，10s/20s 两次尝试永不可达）；恢复/自动续跑的
  Started/Failed 交替不清零，只有新用户生命周期或非模型终态重置计数；日志不可读时 fail-closed。
  工具/策略失败与预算耗尽的失败保持终态，仍由用户决定
  是否重发——恢复只覆盖"请求是好的、通道是坏的"这一种形态。
- 路径、HTTP 方法、字段名和兼容别名均是对外契约；变更前必须检查 `ark-contract`、`web` 与集成方。
- `GET /v1/threads` 支持分页与筛选：`limit` 显式给出时 clamp 到 `[1, THREAD_PAGE_MAX_LIMIT]`，
  `offset` 按确定顺序（active 优先、`last_event_at ?? updated_at` 降序、`thread_id` 兜底）取页，空页即
  最后一页；`archived` 与 `q`（标题大小写不敏感子串）可与分页组合。`limit` 缺省保持旧行为返回全部线程
  （响应仍为裸 `ThreadSummary` 数组），不得暗中套用默认页大小截断既有客户端。每行携带 `running`
  （`TurnRegistry.active_thread_ids` 一次读取，表示该线程有 in-flight 回合，重启后恒为 false）与
  `last_event_at`（索引投影的最新事件时间，列表排序与行内活动时间显示的真源）。每行同时携带
  `children_active`（该线程存在活跃 queued/running 子运行）：来自 `SubagentRegistry::list(None)`
  的**整页一次**读取（`service::threads::active_child_thread_ids`，一次锁而不是每行一次），
  未装配注册表（`subagents.registry` 为 `None`）时为空集 → false，不 panic；详情
  `load_detail` 用 `thread_has_active_children` 按 `list(Some(thread_id))` 给出同一判定。
  `children_active` 与 `running` 是两条独立事实（后台子代理可比父回合多活一小时，父线程
  `turn_completed` 后仍应显示进行中），因此**不参与** `durable_running_ids` 与批量删除的
  "已结束"判定：那个折叠的语义是"回合在途"，子运行阻塞删除由 store 的
  `ensure_no_active_children` 单独负责。`service::threads::summary_of` 只拿得到 meta，
  两个字段都从 false 起，由列表与详情各自覆盖（`create_thread` 返回的 summary 保持 false）。
  durable busy 判定
  （`durable_running_ids`）**先分页再折叠**：每个候选一行 store 往返，全量折叠会让一次分页请求打开
  仓库里每个线程的 writer，探测次数以返回页为界（显式 `limit` 时至多 `THREAD_PAGE_MAX_LIMIT`）。
- `POST /v1/threads` 接受可选 `workspace`：经 `WorkspaceService::validate` 校验（与 composer 的
  新增项目同一条规则）后作为该线程的 workspace 覆盖种子，校验失败返回结构化 400 而不是写入死路径；
  缺省时保持既有行为（回落配置的 default workspace）。编排宿主 `service::threads::create_thread` 的
  显式值与 default 种子**都**统一经 `ark_common::path::normalize` 规范化——default 配置常是原生
  反斜杠形态，不归一会让同一目录以两种字符串进入 `thread.json`，侧栏按原样字符串分组时拆成两个项目；
  scheduler/IM 等其他调用方传 `None` 语义不变。
- **workspace 字符串是侧栏分组键**，所有写入与读取边界必须产出同一形态：`PATCH
  /v1/threads/{id}` 的 `merge_runtime` 对提交值 normalize（空白折叠为未提交，缺省字段保留存量）；
  列表/详情/删行投影 `service::threads::summary_of` 读出时同样 normalize（历史数据与旁路写入的
  兜底）；`GET /v1/workspace` 的 descriptor（arkd `WorkspaceRoots`）输出 normalize 形态。回落
  active root 的比较已按 normalize 进行（bulk delete 与渲染层 rail 同一规则）。
- `DELETE /v1/threads?workspace=…`（`service::threads::delete_settled_by_workspace`）按项目批量删除
  **已结束**的线程：匹配遵循渲染层项目分组规则（显式 override 与路径规范化后比对，无 override 回退
  运行时 active root；默认组不被此动词服务），"已结束"复用列表 busy 标记的同一持久折叠
  （`durable_running_ids`，注册表与日志同源，两种判定永不漂移）。全量 list、durable running 判定与
  候选线程水位读取均在锁外完成；每个候选删除只在其提交临界区持有 `workspace_gate`，并复核 active
  turn、扫描时的水位与当前有效 workspace，扫描期间启动的新回合、新增事件或 active root
  切换会使该候选重新求值而非按旧快照删除。runtime PATCH 与删除提交共用 `workspace_gate`，因此
  有效 workspace 的复核与物理删除之间不能插入元数据变更；确定性回归覆盖“删除已持 gate、PATCH
  等待、删除提交后 PATCH 观察到 NotFound”的合法串行顺序。
  运行中/删除失败的线程逐行进入响应 `skipped`（结构化 `ArkErrorCode`，运行中为 `conflict`），
  不令整个请求失败。响应 `BulkDeleteThreadsResponse`（`deleted`/`skipped`）。
- `GET /v1/threads/{id}` 与恢复会话共用 `service/threads/detail.rs` 的父会话读取逻辑。子会话详情经
  归属校验后使用子会话自己的 writer。条目、附件关联和必要的事件子集由 `read_item_snapshot` 一次返回，
  `summary.last_seq` 只取该快照的水位 N。父会话的 `child_completions` 按通知 ID 保留最新 50 个。
  `child_ids` 另读 `children/runs.jsonl`，每个 child 只保留最新记录，允许与 N 有时间差。
  子会话增量按 `replay_with_watermark` 同一次返回的事件与水位填充 `events`、`highest_seq`。
  快照或增量读取失败时均返回结构化错误，不能跳过数据或回落到 0。
- `InteractiveGates` 只做 HTTP 决议与 reactor gate future 的一次性 rendezvous；`prepare_*` 同步插入
  registry 后才返回 future，resolved 事件仍由 reactor 在实际消费回复后写入。future 自带 Drop 守卫，
  按（id, generation）移除自己的注册：取消/丢弃清理自身，且同 id 重新注册后旧守卫不会误删新注册。
- `running`、`children_active` 和 `runtime_snapshot.active_turn` 来自进程注册表，允许与 N 有时间差。
  父会话空闲时跳过交互事件，取快照期间发现变为活动状态时，至多重读一次带交互事件的完整快照。
  截至 N 已有同回合终态时不再恢复活动回合。按回合 ID 折叠未决请求，分别按审批 ID 和输入请求 ID
  去重，再与当前存活登记求交。缺少登记时让出执行权后复查一次，复查不重放日志或移动水位。
  `ThreadDetail.runtime` 只携带已持久化的每线程覆盖值。
- `service/workbench.rs` 只承载线程历史投影：其中 File 返回已持久化的成功 `read` 工具输出，对应
  `GET /v1/threads/{id}/files`，不直接访问磁盘。四个面板读路由（`/plan`、`/changes`、`/terminal`、
  `/files`）不再整份回放：它们按各自折叠的事件种类做有界回放（`PLAN_EVENT_KINDS` /
  `TOOL_EVENT_KINDS`，经 `SessionStore::replay_events_of_kinds`），响应形状不变。任意文件预览是独立的
  `GET /v1/workspace/file?path=[&thread_id=]`，由 `WorkspaceService::read_file` 按 thread workspace containment
  授权，不能与历史投影混写。workbench 的 goal/todos
  读写端点（`GET/POST/DELETE /v1/threads/{id}/goal` 与 `/todos`）不经回合注册，直接向线程事件流追加
  `GoalUpdated`/`GoalCleared`/`TodosUpdated`/`TodosCleared` 权威事件（todos 经 `validate_todos` 校验），
  空文本 goal 与非法 todos 返回结构化 400。todos 还可由仅父线程注册的 `todo_write` 工具写入同一事件流；
  读侧 Plan 投影不区分写入来源。`validate_todos`（上限 200、id/title 非空且 id 唯一、每个标题最多
  500 个 Unicode 字符）与
  `todo_marker`（`[ ]`/`[~]`/`[x]` 渲染）作为
  共享纯函数宿主在 `service/workbench.rs`：HTTP 路由与组合根的 `todo_write` 工具（见 arkd 设计）是
  仅有的两个调用方，保证持久计划不会因写入路径不同而形状漂移。`todo_write` 写完后用
  `PLAN_EVENT_KINDS` 窄回放构造回执，不再克隆整条含 delta 的事件日志。
- `POST /v1/threads/{id}/fork` 以当前持久水位为切点物理复制前缀线程（不接受任意历史 seq：选择历史
  前缀需要明确的历史 UI，裸露数字会成为一个无法解释选中范围的半成品功能）。
- `/v1/child-runs` 管理族（list/get/delete/abort/steer/resume/thread/events）只解包 HTTP 并转发
  请求。单个子任务路由必须携带 `parent_thread_id` 查询参数，续跑还必须提交非空 `text`，
  缺失或空白时返回 HTTP 400。MCP 发现目录明示续跑的路径、查询和请求体必填条件。执行交给
  `SubagentRunner`/`SubagentRegistry` 端口。行为语义（预算、终态收敛、resume 继承）以
  [ark-delegation 模块设计](ark-delegation.md) 与 [background-subagent-completion 需求](../requirements/background-subagent-completion.md) 为准，handler 不复制规则。
- `GET /v1/runtime/tools` 从一次工具快照构建 `RuntimeToolsReport`，返回版本、名称和描述，避免并发发布时混合不同版本。
- provider model catalog 路由只转发 `ProviderService::models`，不读取、记录或回显 api key/header；具体
  限时、限体积和元数据规范化留在 `ark-llm` / `ark-provider`。
- `GET /v1/runtime/plugins` 只转发 `BaseServices::plugins`（`PluginHostService::report`）的
  `PluginHostReport`；handler 不读插件 registry、不重新解释字段。插件服务未装配时返回
  `runtime_unavailable`/503，因为空列表会与“确实没有插件”混淆。该报告只读。
- [插件生命周期](../requirements/plugin-installation.md)路由受运行时鉴权保护。
  `POST /v1/runtime/plugins/{id}/upgrade/preview` 返回禁止缓存的预览。
  安装、卸载和 `POST /v1/runtime/plugins/{id}/upgrade` 通过独立 Tokio 任务调用宿主，即使请求方断开连接，
  已启动的切换或回滚仍可继续。`DELETE /v1/runtime/plugins/{id}` 将查询参数转给
  `uninstall_with_options`，省略 `delete_data` 时保留数据。权限差异、版本判断和目录事务均归宿主。
- `GET /v1/runtime/capabilities` 返回 `ark-contract` 的 `CapabilitiesResponse`。能力按宿主归属分别派生：
  `tool` 来自工具注册表、`model_provider` 来自 provider 表（handler 合成），`ui_page`/`ui_panel` 来自
  `BaseServices::ui` 的注册结果。handler 与组合根都不得保留平行能力清单或第二份导航表。未装配
  UI 总线时返回空能力与空 catalog，不能宣称 `ui_page`。catalog 按 `required_caps` 过滤，
  不满足条件的页/面板不进入响应。
- loopback API 默认不对浏览器开放跨域访问。为 Tauri 桌面壳，仅精确允许 Windows 的
  `http://tauri.localhost` 与 macOS/Linux 的 `tauri://localhost` origin，且只允许 GET/POST/PATCH/DELETE
  和 `accept`、`authorization`、`content-type` headers；禁止将其放宽为 `*`。
- `POST /v1/threads/{id}/rewind` 仅在没有活动回合时接受 `turn_id` 或 `seq` 之一；目标 turn 从其
  `turn_started` 处开始物理删除。目标扫描与历史回放在 `workspace_gate` 外完成；提交前在锁内复核
  active turn、lifecycle epoch，并通过 `TurnRegistry::reserve_rewind` 取得与压缩相同的线程预留后立即释放
  gate。磁盘截断在 gate 外执行，预留期间阻止新回合与第二次 rewind。水位过期则释放预留并重新求值，
  不能依据旧快照截断新回合。
  成功响应含新的 `last_seq`，重复请求同一已记录目标幂等返回；SSE 的 `thread_rewound` 事件要求客户端
  重新读取线程详情。
- `POST /v1/subagents/config` 是子代理开关和并发上限的专用热更新入口，内部复用
  `ConfigPatch.subagents` 的校验、替换和持久化语义，并与 `/v1/runtime/config` 一样返回
  `ApplyResult`；不得路由到其他 split-config 占位 handler。
- `PATCH /v1/threads/{id}` 写入 runtime 前必须通过 `ProviderService::endpoint_available` 校验显式
  provider，且非空 model 必须有可解析 provider；校验失败不得写入 store。覆盖字段按
  `merge_runtime` 的 `patch.or(current)` 逐项合并（本端点不支持经 PATCH 单项清空覆盖）；`autonomy`
  经 `Autonomy::parse` 校验，`reasoning_effort` 仅接受 `REASONING_EFFORTS`（`off|low|medium|high`），
  空串视为未设置。覆盖语义在回合侧的解析见 [arkd](arkd.md)。请求含 `runtime` 时，读取、合并与写回
  都在 `workspace_gate` 内完成，与 bulk-delete 的有效 workspace 复核/物理删除串行。
  `POST /v1/threads/{id}/turns` 在注册回合前拒绝超过 `ark_contract::MAX_TURN_TEXT_BYTES` 的 UTF-8 文本。
- `POST /v1/workspace/validate` 只转发 `WorkspaceService::validate` 的目录存在性校验，并使用
  `ark_common::path::normalize` 返回规范化路径；handler 不得复制工作区解析规则。
- `GET /v1/workspace/file?path=[&thread_id=]` 在 `spawn_blocking` 中调用
  `WorkspaceService::read_file`（磁盘 I/O + canonicalize；root 在阻塞调用前捕获，并发切换只影响
  下一次预览的快照语义），返回工作区边界内的 `WorkspaceFilePreview`；无 active workspace 是结构化 404。
  **授权 root 按回合同一顺序解析**：`thread_id` 指向带 workspace 覆盖的会话时用该覆盖，否则用进程
  lease；`thread_id` 不存在或非法直接报错而不回退（回退会把已删会话的请求答成另一个项目的同名文件）。
  containment 与大小上限语义归 [ark-workspace](ark-workspace.md)，见
  [文件预览需求](../requirements/workspace-file-preview.md)。
- `POST /v1/workspace/pick` 在 `spawn_blocking` 中调用 `FolderDialogService::pick_folder`（原生对话框是
  模态 UI，请求取消不关闭已弹出的对话框）；端口未装配时 `runtime_unavailable`/503，返回
  `FolderPickResponse`，`path` 省略即用户取消。见 [workspace-switch 需求](../requirements/workspace-switch-and-git-diff.md)。
- `POST /v1/runtime/log-dir/open`（无请求体）在 `spawn_blocking` 中调用
  `BaseServices::log_dir_opener`（`LogDirectoryOpener`）打开组合根日志目录，返回 `OpenLogDirResponse { path }`；
  端口未装配时返回 `runtime_unavailable`/503，打开失败返回结构化错误（见[帮助菜单需求](../requirements/help-menu.md)）。
- `GET /v1/threads/{id}/trace-timeline` 的折叠中,`reasoning` /
  `assistant_message` item 不再产出独立 span:它们按 item id 折叠后作为文本片段
  挂到含其 `created_at` 的最窄模型调用窗口 `[usage.timestamp-duration, usage.timestamp]`
  的 `model_call.details`(升序,同类多段保留);窗口外或无 `duration_ms` 的旧日志
  片段在投影中丢弃。投影逻辑在 `api/handlers/trace_timeline.rs`,单测在同目录
  `trace_timeline/tests.rs`。`model_call` 行还把该条 `usage` 事件快照成
  `TraceSpanUsage`,逐字段拷贝 token/缓存/费用,不在读侧聚合,也不伪造 provider 未上报的字段。
  工具调用按 occurrence 保留:每个 call id 用 FIFO 队列配对 Started/Finished, Finished 的
  `item_id` 优先、回退 Started 的 `item_id`;item-backed 行只按真实 item id 去重。旧日志无 item id
  时仍用 store 的确定性 `tool_call:{call_id}` 键兼容去重,新日志重复 call id 不得合并。
  每次 CompactionStarted 开一个窗口,Completed 关闭最早未完成窗口;无 open 时 Completed 记为点。
  checkpoint item 仅在 `created_at` 落入匹配窗口时去重,未匹配仍输出。
- `GET /v1/threads/{id}/usage` 与 `GET /v1/debug/llm-rounds` 都只从权威 `usage` 事件投影（每轮模型
  调用恰好一条），不维护第二套用量真源。`usage.duration_ms` 优先采用 agent 循环实测的模型调用耗时
  （不含工具执行），并作为轮次耗时的唯一 wire 载体。线程 usage 聚合直接对这些样本做严格折叠，不为
  旧日志缺失值补时；只有诊断用的 llm-rounds 投影会在单个旧样本缺少耗时时回退到回合边界窗口。
  同一次重放还发布 `last_valid_prompt_tokens`：只接受正 `prompt_tokens`，全零样本照常计数和累计，
  但不覆盖最近一次有效读数；从未出现有效读数时省略该字段。同一窄回放折叠最新的 `ContextUsage` 事件，
  以 `last_context_usage` / `last_context_usage_seq` 返回请求构成估算及其水位；该事件不进入累计 token，
  也不写入 `usage.jsonl`。`ThreadUsageResponse.last_seq` 返回同一份
  事件输入的最后一条持久日志序号（空日志为 `None`），让客户端能精确重放响应水位之后的 live usage 帧，
  避免首次加载时把 lifetime 样本数误当成实时覆盖数。两条路由都按各自折叠的事件种类做有界回放
  （usage 侧含 turn/gate 生命周期、`Usage` 与工具调用时间戳；llm-rounds 侧含 turn 生命周期、`Usage`
  与 `Error`），`last_seq` 取同一条 writer 命令带回的水位，因此既不整份克隆日志，也不与样本错位。
- **同一路由还投影"活跃时长"读数**（`ActiveClock`，与 usage 折叠同一次日志重放）：每个回合的
  `active_ms` 是 `turn_started` 到终态事件之间的挂钟时间，**扣除回合停在审批/用户输入门禁上的窗口**
  （`ApprovalRequested/UserInputRequested` 冻结时钟，对应 Resolve 事件恢复；gate 打开即计入
  `gate_suspensions` 计数，未决即死的 gate 也计数但不冻结额外时间）；运行中回合延伸到最新事件时间戳。
  回合之间的间隙只在线程总计里计入 harness 主动插入的部分——`auto_continuation`/`auto_recovery`
  标记的 `turn_started` 把上一回合终态到本次开始的重试退避计入新回合的 span；用户发起新消息前的
  空闲不算（那是用户思考，不是会话在工作）。工具执行、HTTP 层重试、恢复退避、子任务运行全部计入。
  光标只前进不倒退（时钟偏斜只会停摆不会回拨）。运行中回合的最新事件 horizon 包含 `Usage` 与
  `ToolCallStarted/ToolCallFinished`，因此末尾工具执行也计入活跃时长；这些工具事件只延伸 horizon，
  不单独 bank 区间，已闭合回合仍以 terminal 为终点。无 usage 样本的回合（首轮前即失败）也产出
  `TurnUsage` 行，其 token 字段为零——行存在的意义是携带 active 时长。
- **会话内每个回合的耗时读 `GET /v1/threads/{id}/usage` 的 `turn_usage`，不读 llm-rounds**：该聚合
  路由对线程日志做有界回放后逐回合折叠（`TurnUsage`，含 `turn_id`/`samples`/扁平化 `usage`/`active_ms`/
  `gate_suspensions`），且与线程总计
  用同一次折叠，因此 token、费用等可加字段按构造一致。`duration_ms` 采用 `Usage::merge` 的严格聚合：
  只有全部实际 usage 样本都有耗时才求和，任一样本缺失则该回合及线程聚合均为 `None`，不会显示部分和。
  缓存计数同样遵循 `Usage::merge` 的严格折叠：任一实际折叠输入缺少 hit 或 miss，聚合的两个缓存计数
  与命中率均为 `None`。
  llm-rounds 是有界诊断分页，长会话会把整个
  回合挤出单页，用它求和曾让回合头部把真实几分钟显示成几秒（渲染层缺陷已随本次改动消除）。
  llm-rounds 以 `limit`（缺省 `LLM_ROUNDS_DEFAULT_LIMIT`，clamp 到 `LLM_ROUNDS_MAX_LIMIT`）与
  `offset` 分页，无 `thread_id` 时至多扫描最近 `LLM_ROUNDS_MAX_THREADS` 个线程；诊断字段不包含
  prompt、API key、header 或用户敏感正文。
  错误归属依赖回合终态事件闭合：末轮之后、终态之前的 `Error` 事件在 `TurnCompleted/Failed/Aborted`
  到达时归入末轮；仍在运行的回合不产出这部分归属，属预期语义而非丢数据。
- `GET /v1/threads/{id}/trace-stats` 的会话总时长只以生命周期锚点计算：首个 `TurnStarted` 到当前
  turn 的 terminal；terminal 后的非 turn 事件不延长终点，只有最后仍运行的 turn 延到最新事件，
  单个 start 无后续事件时为 0。失败工具的 `Error` 窗口从 failed `ToolCallFinished` 起到下一个任意
  `ToolCallFinished` 或 turn terminal；成功 finish 与 terminal 都清空 sink，不把窗口外 Error 挂到旧行。
- `POST /v1/sessions/{id}/resume-thread` 把 session id 兼容为 thread id（本运行时只有线程一个持久
  会话对象）：返回与 `GET /v1/threads/{id}` 完全一致的 `ThreadDetail`；未知 id 结构化 404，坏 id 400，
  绝不隐式创建会话。
- `POST /v1/threads/{id}/review` 启动真实的代码检视回合：复用 `start_turn` 的注册/冲突/未知线程语义，
  提示词由该线程权威的 workspace change 投影构成（有界，不回显敏感正文）；响应与普通回合相同为
  `202` + `TurnSummary`，进度经事件流按返回的 turn id 追蹤。变更投影在回合注册前计算，是对提示词的
  近似快照：若并发回合刚结束，检视模型可用 read 工具按需复核最新状态。
- `GET /v1/threads/{id}/export` 输出版本化（`THREAD_EXPORT_FORMAT_VERSION`）、确定性、可移植的会话
  导出：仅含摘要元数据与升序 `seq` 的完整权威事件日志，不含导出时间戳、凭证、API key、header 或
  附件载荷；相同 store 状态两次导出字节一致。

## 持续目标（当前实现）

`POST /v1/threads/{id}/goal/control` 是显式的启动、暂停、编辑和恢复入口，
复用原计划投影、回合注册与 SSE。原被动目标写入仍不启动模型。
`service/turns/goals` 只串行化同一线程的目标状态读改写，调用 pre-start hook 前释放；
回合注册仍在 workspace_gate 内复核生命周期及子任务通知代次。只有拥有执行权的回合
可以结算目标。用户停止、归档、更新、清除及新的回合均优先于未开始的自动续跑。
跨进程或 fork 中失效的活动记录在读侧显示暂停，用户需显式恢复。

Goal 回合正常结束后检查当前最终回复、本次目标待办、子代理交付及剩余额度。需等待子代理时
复用原有 completion inbox 唤醒，禁止同时启动普通 child continuation。模型错误直接阻塞，
避免与普通 AutoRecovery 叠加。完成判据及范围见 [持续目标](../requirements/goal.md)。

## 会话标题：首轮开始时命名

`service/thread_titles.rs` 在首个显式用户回合**启动时**（回合已注册、worker 尚未运行），把占位标题替换为
首条消息开头截断的短标题——改名与它的 `ThreadUpdated` 事件在第一个模型 token 流出前就已落盘，因此每个
客户端在第一帧事件里看到的就是真实标题，不存在"先显示占位、回复完成后才改名"的窗口。策略纯本地：无模型
调用、无 provider 依赖、无超时预算；标题即消息开头（与 IM 线程从首条消息派生标题的既有策略一致），空白折叠
后按字符边界钳制到 40 字节。占位集合（`New thread`/`Untitled thread`/`新会话`，覆盖 HTTP 创建、store
归一化与 web 本地化三个兜底）也在本模块。

- 只在**显式用户回合**（`TurnSource::User`）的启动路径触发，且在 `start_turn_as` 内于 worker spawn 之前
  同步执行：IM 线程已从首条消息派生标题，自动续跑没有 composer 文本，review/scheduler 的 prompt 是系统
  文本而非用户会话名，均不参与命名；回合已被接受，命名是尽力而为——线程不可读、改名失败或事件写入失败
  一律保留原标题并记 warn，永不使回合失败。
- 线程当前标题必须是占位——用户手动的改名是意图，永不覆盖。
- 改名走 `SessionStore::rename_thread` 加 `PATCH /v1/threads/{id}` 同一款 `ThreadUpdated` 事件，只有
  一条写路径；客户端因此对自动改名与手动改名一视同仁。
- web 侧 `renameThreadRow` 把流上的 `thread_updated` 折叠进列表行（与手动改名共用），列表接口在下次
  刷新时仍是权威。

## 定时任务调度服务

[定时任务需求](../requirements/scheduled-tasks.md) 的「调度与执行」落在 `service/scheduler.rs`,
它只拥有**循环**与**结果折叠**,节奏数学仍在 `ark-schedule`:

- `spawn` 先 `reconcile` 再进入 tick 循环,`TICK_INTERVAL` 为 30 秒;循环由 `serve` 在监听绑定后
  启动,headless `run` 不启动它。总开关只门控触发(`tick`/`run_now`),
  `reconcile` 的修复(`running`→`aborted`、misfire→`skipped`)不受开关影响——否则开关关闭期间
  崩溃遗留的 `running` 会一直在设置页显示运行中。循环退出有两条路径:
  `/v1/shutdown` 的广播,以及 `Ctrl-C`/drain 只置标志位的路径——后者靠每轮循环顶部的
  `is_shutting_down()` 检查收敛,最多晚一个 tick,不需要额外的唤醒通道。
- `tick` 把每个任务分类为 `NotDue`/`Due`/`Misfire`(`MISFIRE_GRACE_SECS` 为 300 秒)。
  `Misfire` 记一条 `skipped` 并推进 `next_run_at`,不补跑;`Due` 按 `next_run_at` 升序串行执行。
  同一任务上一次运行还没结束(`InFlightGuard` 未释放)时,本次到期记 `skipped`
  (`previous run was still in flight`)并推进,绝不排队。
- `begin` 在建线程前捕获 prompt/workspace/provider/model/autonomy 的不可变执行快照,runtime
  与后续 prompt 都使用该快照。`set_thread_runtime` 或 `running` marker 失败时补偿删除新建线程;
  marker 更新闭包只比较这些执行字段(不比较 `updated_at`/`last_run` 或整个任务),若 PATCH 已交错
  改变执行字段则放弃本次、清理 orphan thread,下一 tick 使用新快照。misfire 仍使孤儿数量有界,
  但失败路径不再主动遗留孤儿。
- `drive` 通过 `BackgroundTurns` 启动真实回合，沿用 HTTP 的文本上限、单回合冲突、
  workspace 租约与附件校验。成功时只取该线程、该回合最后一条非空 assistant 文本。
  回合没有文本时保留空摘要，未能确认结果时记录失败。
- **一次运行只有一条历史**。`running` 标记只写 `last_run`,有界历史只存终态:成功后历史里是
  一行 `completed`,而不是 `running` 加终态两行。`reconcile` 关闭上个进程留下的 `running` 时
  也把 `aborted` 折进历史(旧文档里的 `running` 行就地改写,不追加第二条)。
- 节奏从**完成时刻**重算(`apply_next_run_at`),因此耗时 10 分钟的 interval 任务不会在结束后
  5 分钟又触发一次。
- `run_now`(`POST /v1/schedules/{id}/run`)在返回前就写好线程与 `running` 标记,响应即可反映
  客户端将观察到的状态;主开关关闭、任务已停用(与 tick 的 `NotDue` 语义对齐,需先启用)或该
  任务仍在运行时返回 `Conflict`/409,主开关只影响触发,不影响 CRUD。

路由 `/v1/schedules`(CRUD + 立即运行)只解包 HTTP 并调用调度服务;捕获的输入与不存在 id 的错误
沿用端口的结构化错误码。

## 回合交接与后台结果（当前实现）

`TurnSource::text()` 提供校验、命名、恢复及模型输入共用的正文。自动续跑没有用户正文。
显式回合、持续目标和子任务通知续跑只在 `Reservation::dispatch` 构造 `TurnJob` 并交给同一个
`TurnRunner`。带 `request_id` 的用户启动仍由回执任务负责到发布，断开单个等待者不会取消共享启动。
目标写入从发送持久化命令起由独立任务持有，接管失败时只在记录仍属于本次目标时写入暂停补偿并退回
未派发的轮次。编辑、清除及显式暂停优先。

`service/turns/completion.rs` 的 `BackgroundTurns` 只提供启动、等待和停机判定。IM 与调度不按轮询读取
仅保留最近 8 条终态的注册表。每次启动持有独立的完成通知，监督任务在终态确认后发送结果，持久化
失败则发送错误。通知通道意外关闭时，按线程和回合读取一次持久生命周期记录，最长等待 5 秒。
找不到记录或读取失败时返回错误。关停由共享取消令牌唤醒，已关停时新等待者也立即退出。
IM 保留先订阅的 live 通道，两条路径均按线程与回合判定终态。成功回复来自该回合的持久条目，
不拼接流式片段，不回退到相邻回合的答案。若终态已确认而读取回复正文失败，返回
`ReplyUnavailable`。调度器记录失败，IM 提示用户查看会话并确认收件，避免重放已完成的任务。

turn 启动与线程创建的编排宿主是 `service` 层（`service::turns::start_turn`/`start_turn_as`/`Reservation::dispatch`、
`service::threads::create_thread`、`service::compaction::ensure_checkpoint`）：HTTP handler 只做
解析与状态码包装。scheduler 以 `TurnSource::Scheduled`、IM 以 `TurnSource::Im` 调用同一编排，
continuation/recovery 使用各自的系统来源，并直接使用 `ArkError`。
`service` 层不得引用 `api::handlers` 或 `ApiError`（`serve.rs` 为绑定路由表的结构性豁免）；
错误到状态码的映射仍集中在 `api::error`。

IM 渠道编排（[IM 渠道接入需求](../requirements/im-channels.md)）居 `service/im.rs`
（生命周期：sync 对账、渠道启停、启动前重放 durable inbox）与 `service/im_inbound.rs`
（消息管线：过滤/去重/每会话串行队列/`start_observed(TurnSource::Im)`/回复等待与投影）。
回合经 `TurnSource::Im` 走与 HTTP 同一 `start_turn` 校验路径；回复文本在终态后按本回合
`turn_id` 从线程投影取（同 scheduler 摘要先例），不用 delta 累积。路由
`/v1/im/channels`(CRUD)、`/v1/im/channels/{id}/verify`、`/v1/im/bindings`、
`/v1/im/weixin/login/{start,wait}`(确认后端直接建渠道,经容量校验、默认停用)只解包
HTTP；
总开关 `config.im.enabled` 只门控连接不门控编辑。受管 HTTP 传输不可用时，仍可查看和编辑渠道，
同步任务保留持久收件箱并跳过连接与重放。已满足启用和凭据条件的渠道显示 `error`，
未启用渠道保持 `disabled`。验证与扫码登录返回 `RuntimeUnavailable`。

IM durable inbox 的提交顺序是 write-ahead：适配器的一批消息经 `ImStore` 一次原子
rewrite 全部落盘；server 对每条消息先原子提交 `queued=true` 与最终平台 cursor 并保留
记录，再放入内存 conversation queue，最后才向适配器发 admission ack。磁盘与内存
之间没有跨介质原子事务，因此“先提交可重放记录、再入内存”确保任何崩溃点都不会出现
cursor 已前进而消息无持久副本。新渠道 transport 启动前重放 pending 与 queued 记录；
重放按 `ImInboxId` 跳过仍被 live queue/处理任务持有的同一记录，避免 reconnect 重复
执行，同时绕过平台 `(chat_id, message_id)` 去重，避免旧 dedup 缓存误删失去内存队列的
queued 记录。live claim 还按 `(channel_id, chat_id, message_id)` 持有平台身份：若另一
durable id 指向同一活跃平台消息，先原子 `discard_inbound` 再 ack，原记录仍负责后续完成；
删除失败时 withhold ack。transport 失败后 supervisor 继续 admit/ack 已落盘的缓冲 delivery，
待 sender 关闭才发布错误运行态，不会因失败分支先结束而丢失可重放记录。

只有消息处理到达回合终态才 `ack_inbound` 删除。建线、订阅或启动失败、shutdown 中断、
1800s 等待超时都保留记录供后续重放;新消息遇到已满队列仍回复 busy 后终端丢弃,但
durable replay 遇到满队列只保留记录,并在当前 supervisor 内等待容量后继续入队,
不能把已入队工作降级成 busy 丢弃或停到下次重启。该协议是至少
一次语义:回合已完成而 ack 尚未写入时崩溃,重启可能再次执行同一回合。

## 路由清单

当前路由以 `src/api/routes.rs` 为准。新增或修改路由必须同步更新 wire DTO、接口测试、渲染层 client
和对应需求设计；不在本文维护第二份易漂移的完整路由表。`protected_routes()` 按资源域拆为一组私有
builder（threads/turns/diagnostics/providers/platform services/settings/workbench/gates/memory/
child-runs/sessions/schedules/im/subagents/pending），每个函数一个域、不超过函数行数上限；合并
结果仍是本文件拥有的唯一可审计路由面。线程接口测试按主题拆在 `api/handlers/threads/tests/` 下。
同目录的 `speech_provider_tests.rs` 复用该模块的 `ProviderService` 替身，验证听写服务配置的
鉴权、解析、选择、清除和错误响应。

附件路由为 `POST /v1/attachments`、`GET /v1/attachments/{id}`、`DELETE /v1/attachments/{id}`、
`GET /v1/attachments/{id}/content`、`GET /v1/attachments/diagnostics`，以及线程侧的关联入口
`POST /v1/threads/{id}/attachments`。上传采用 JSON Base64；
handler 在解码前按存储端口的最大字节数限制编码长度，超限或非法 Base64 返回结构化 400。仅上传路由
以 `DefaultBodyLimit` 放宽至 Base64 编码上限加 64 KiB JSON 余量，并把提取阶段的超限映射为同一结构化
校验错误；其它 API 路由仍保留框架默认限制。字节签名与声明 MIME 不符时存储层返回
`mime_mismatch`/422；未声明或无法识别的 MIME 不被拒绝。内容下载设置持久化 MIME（无效或缺失时为
`application/octet-stream`）、精确 `content-length`、`X-Content-Type-Options: nosniff`，以及采用仅
ASCII 安全文件名的 `Content-Disposition: attachment`；非 UUID、缺元数据或缺字节文件统一为 404。

关联路由挂在线程路径下是刻意设计：URL 本身就声明了是哪个线程获得授权，handler 无法被诱导去授权别的
线程。关联先确认线程与附件都存在；同一对已关联时不追加事件，仍返回 201。关联结果只由持久化的
`attachment_associated` 事件表达，不新增关联表。`DELETE /v1/attachments/{id}` 在该 id 被任一线程关联时
返回 `attachment_in_use`/409 且不删字节；未关联时删除字节并返回 200。本期不提供解绑路由。

`service/attachment_auth.rs` 的 `attachment_ids` 统一折叠附件关联。详情使用同次快照中的关联事件，
回合起点授权、删除守卫及 `orphan_count` 经 `thread_attachment_ids` 重新读取持久关联。
`authorize_turn_attachments` 只在附件已关联到**本线程**时放行。未关联（包括存在但属于其它线程）统一返回
`attachment_not_associated`/404，不用错误码泄露 id 是否存在，也不因重复传参写入重复事件。

工作区路由只经 `WorkspaceService` 读取 active view、执行 switch 和取得 diff。切换时将 parent
`TurnRegistry` 与 active child 数相加；非零即返回 `Conflict`/409，不能隐式取消。diff 响应带
服务读根时的 generation，HTTP 层原样透传，客户端必须丢弃 generation 已变的旧响应。`status` 与 `diff` 都会拉起 `git` 子进程
（每次调用有硬超时），因此与 `file`/`pick` 一样在 `spawn_blocking` 中执行，不占用异步工作线程。

`/v1/memory` 的 GET、POST、PATCH、DELETE 及 `/v1/memory/diagnostics` 仅解包 HTTP 并调用
`MemoryService`。服务未装配时返回 `runtime_unavailable`/503；输入和不存在 id 的错误保持端口的
结构化错误码，handler 不复制持久化或校验规则。

## 待审计划：请求构成诊断

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划让 `llm-rounds` 以 request id 关联
agent 发射的 request started、retry、usage、模型失败/取消，输出分段估算、调用时 provider/model、cache
hint 与终态；失败、取消、incomplete 的 usage 保持 `null`。旧日志继续从 `Usage` 生成兼容行并显示
unknown，不读取当前线程设置回填。该计划尚未实现。

## 验证

- `cargo test -p ark-server diagnostics::tests` 覆盖 usage 折叠、LLM round 诊断和 `ActiveClock` 的
  completed/failed/aborted 终态、gate 排除、末尾工具 horizon 与时钟偏移路径；
  `trace_stats::tests` 与 `trace_timeline::tests` 覆盖生命周期时间锚点、错误窗口、compaction 配对、
  重复 call id 与 item 导航兼容。
- `cargo test -p ark-server shutdown` 覆盖停机取消与迟到 completion wakeup 抑制；真实 listener 的
  优雅停机还需验证 202 响应后进程在 drain 预算内退出。
- core 验证在 workspace check 后执行 `cargo clippy --workspace --all-targets -- -D warnings`；
  diagnostics 的终态匹配显式忽略不参与计时的 `turn_id`，保证该门禁不被未使用绑定阻断。

## 队列重试和批量删除（当前实现）

- POST /v1/threads/{id}/turns 携带 request_id 时，在当前服务进程最近 2048 个请求的有界窗口内按线程和请求键共享启动回执。并发重复提交等待同一启动结果，已接收时返回最初的回执，当前运行状态以 SSE 和回合查询为准。同键不同内容拒绝。冲突或注册失败可重试，删除线程回收其回执。服务重启、缓存淘汰后不保证去重，客户端遇到交付不明仍应暂停。
- 移动会话的 runtime PATCH 和批量删除使用同一把 `workspace_gate`。批量删除在锁内重新读取候选会话的工作区归属，再检查事件序号并提交删除。元数据 PATCH 不递增事件序号，不能只看序号。

## 应用会话与来源（当前实现）

受保护的 /v1/runtime/apps/{page} 以 GET 打开页面，其余操作为 POST run、check、close、read、cancel-reads、
tasks/{id}/cancel 和 GET tasks/{id}/events。打开时校验当前 catalog 和注册快照。
最多 32 个实例，每个一小时，每分钟最多 8 个任务和 40 次来源读取，单实例同时只有一个任务。
SSE 只返回阶段快照，晚订阅可读终态。关闭、退出或注册撤销会终止等待。旧实例请求返回 app_inactive。
来源引用按实例维护，最多 512 个，只接受搜索适配器返回的来源和正文的实际链接。
手工地址由宿主页面独立确认。响应不缓存，原文不写入会话。九个交互接口从 MCP 发现中排除。

## GitHub 插件中心（当前实现）

[目录、资源和安装接口](../requirements/plugin-center.md)使用既有运行时鉴权，
`handlers/plugin_center.rs` 委托 `PluginCenterService`。响应禁止缓存，二进制与文档指定媒体类型并禁止嗅探。
安装确认沿用独立任务，连接关闭后仍完成提交或回滚。

## Code 工单（当前实现）

`POST /v1/runtime/apps/{page}/code` 为宿主私有入口，排除 MCP 发现。list、create、detail、pause
处理工单和查询，approve、revise、resume、retry_test 按工单修订校验。Session 与 AppPage 同时有效才允许操作。
应用服务持有工单索引和工作区租约，线程注册表排斥并发回合。执行器、受限工具、文件对照、
命令验证、阶段推进和持久化分开维护。长时间的模型和命令调用不持有工作区全局锁。
工单记录位于 data/code-runs，独立 Code 线程通过会话 writer 追加阶段通知。见[工单设计](../requirements/plugin-code-session.md)。
