# 交互 gate 与活跃回合恢复设计

> 状态：**当前实现**。同一存活 arkd 进程通过 detail runtime 快照和 web seed 恢复可控制 gate/回合
> 视图；重启后遗留 parent turn 在启动时收敛为 aborted。本需求不恢复崩溃前的 reactor。

## 实现进度

- 当前已实现：`ThreadDetail.runtime_snapshot`、interaction 窄事件查询、live waiter 与持久事件的交集投影，及
  web 在 detail 水位建立 SSE 前恢复 active turn 与待处理 gate。
- 当前已实现：arkd 启动时扫描每个 thread 的 turn 生命周期，对遗留非终态 parent turn 幂等追加
  `TurnAborted`，reason 固定为 `runtime restarted before turn could finish`。
- 当前已实现：supervisor 收尾只回放一次窄生命周期事件，缺失起点时按原恢复尝试号、附件 ID
  和自动续跑标记补写 `turn_started`。已有终态仍通知观察钩子，不重复补写终态。
  回放或追加失败时跳过后续调度，正常运行中释放回合槽位，关机期间保留未收敛记录。shutdown drain
  在超时后仍有未收敛 turn/child 时返回 `runtime_unavailable`，由 serve 向上传播。
- 当前已实现：模型失败自动恢复以恢复链起始回合的第一条用户消息 ID 去重。原消息仍在持久历史中
  且没有成功回合的回复时才原位恢复，后续同文或带原文前缀的 steer 必须完整保留。检查点已经折叠
  原消息时仅在本轮上下文补入请求，连续重试也不能新增重复气泡。末尾
  `Tool` 结果和失败回合的助手片段不阻止抑制。带图请求中途断流时，恢复回合须将重新授权后解析的图片
  和预览放回模型历史中的用户消息，投递与本次审计一致，且不重复落盘用户消息。
  恢复 Started/Failed 交替不清失败 streak，仅新用户生命周期或非模型终态重置。

## 目标与非目标

页面刷新、切换线程或短暂 SSE 断线后，Code 页面必须重新获得同一存活进程中的活跃回合、待审批和待输入
的权威快照，使用户能继续 Steer、终止或处理 gate。

不包含重启后恢复模型调用、工具执行、SteerQueue 或 oneshot waiter；`InteractiveGates` 和
`TurnRegistry` 是进程内控制对象，重启后不可伪造为仍可操作。

## 当前实现

回合预留期间仍阻止竞争启动与工作区变更。线程详情、恢复接口和回合查询在执行任务接管前不向客户端
暴露可操作的回合，提前提交的更正不能得到 202，子任务通知保留在持久收件箱。
预留取消无需客户端等待不会产生的终态事件。

`ThreadDetail.runtime_snapshot` 返回当前 `TurnRegistry` 已交接的 active turn，以及由 interaction 窄事件查询和 live
waiter id 交集得到的待处理 gate。web 在 detail 的 `last_seq` 建立 SSE 前 seed 该快照；后续状态仍由 SSE
terminal/resolved 事件推进。事件日志仍是唯一持久化真源，已含 `turn_*`、`approval_*`、`user_input_*`
与 `turn_steered`。

web 的 `SessionStatsBar` 与 `TurnBlock` 共用 `gatePendingSince` 计算活跃时钟冻结点：
`pendingGateCounts[turnId]` 为 0 或缺失时 O(1) 返回空，只有计数大于 0 才筛选该 turn 仍为 pending 的
approval/user input，并取最早有限 `requested_at`；durable resolved 历史不参与。本地决议后计数保留到
durable SSE，若已无 pending-status 记录则冻结在 `turnLastEventAt`，不向当前时间延展。该规则只约束
UI 活跃时长估算，不把本地 204 当作权威 resolved，也不改变 reducer 的计数释放与活跃时间保护。

## 已批准方案

### Wire

`ark-contract` 新增并嵌入 `ThreadDetail.runtime_snapshot`（serde default 的加法字段）：

- `active_turn: Option<TurnSummary>`；仅反映 `TurnRegistry` 中当前存活的回合；
- `pending_approvals: Vec<PendingApprovalView>`；
- `pending_user_inputs: Vec<PendingUserInputView>`。

gate view 必须带稳定 gate id、turn id、请求内容与请求时间；不含 sender、工具参数、凭据或模型上下文。
老 JSON 缺少 `runtime_snapshot` 时反序列化为空，生成 TypeScript 后由 web 使用生成类型。

### 权威与并发

父会话详情与恢复接口使用 `SessionStore::read_item_snapshot`。正文、附件、完成通知和交互事件取自
同一会话日志的同一水位 N。子会话详情使用自己的条目快照，子会话增量与 `highest_seq` 来自同一次
`replay_with_watermark`。当读取失败时，返回错误，不允许用其他查询的序号推进客户端游标。

`ark-server` 以截至 N 尚未解决、同回合尚无终态的 gate 为候选，分别按审批和输入请求 ID 去重，
再核对当前活动回合及 `InteractiveGates` 的存活登记。若候选没有对应登记，只让出执行权并复查一次。
HTTP 的 resolve 仍只向存活 oneshot sender 发送，历史记录不能使已取消或重启前的 gate 可提交。

reactor 的 gate 顺序固定为：先同步 `prepare_*` 注册（方法返回前完成 registry 插入），再 append
`*_requested` 事件使其对 SSE 可观察，最后 await 返回的 gate future。事件可观察时 id 必须已可 resolve，
否则客户端收到事件立即 resolve 会命中 404 窗口（实测 4/4 复现）。gate future 所有权单一：select 落败
分支被丢弃时其内部 Drop 守卫按（id, generation）移除自己的注册，取消路径不显式重复清理，且同 id
重新注册后旧守卫不会误删新注册。append 失败（`?` 提前返回）同样丢弃已注册 future 并触发守卫清理；
append 是短时本地持久化边界，跨 crate 断言“append 后无 live id”依赖与 direct-drop 的所有权测试等价，
不为此引入生产测试钩子。

进程内注册表和独立子任务日志允许相对 N 有时间差。SSE 从 N 之后的事件补齐变更，已移除 waiter 的 POST 返回
既有 404。web 不把 204 当作权威 resolved，仍等待 SSE 或下次 detail。

### 生命周期

- 同一存活 arkd：刷新 detail 恢复 active turn 与仍等待的 gate；Steer 进入该 turn 的既有队列；中断取消
  reactor，Drop 移除 waiter，reactor 持久化唯一终态。
- arkd 重启：reconcile 后扫描每线程的最新非终态 parent turn，一次性追加 `TurnAborted`，reason 为
  `runtime restarted before turn could finish`；不得追加 gate resolved、重放工具/模型或重建 waiter。
- 正常 shutdown 先按既有流程取消并等待；只有终态补偿持久化成功且 registry/child 均收敛才视为
  drain 成功。持久化失败保留未结算状态并让 serve 返回 `runtime_unavailable`；下次启动扫描仍幂等，
  已落盘终态的回合不再写入，缺失终态的遗留回合按重启规则收敛。

## 模块责任

| 模块 | 责任 |
|---|---|
| `ark-contract` | runtime/gate wire DTO 与 TS 导出 |
| `ark-ports` / `ark-store` | 详情和增量的同次水位读取、交互窄查询、启动收敛所需枚举 |
| `ark-server` | detail 投影、thread 归属校验、HTTP adapter |
| `ark-agent` | 不变；仍是唯一 reactor 与 gate 事件写入者 |
| `arkd` | 启动收敛与 live registry/gate 装配 |
| `web` | detail seed、SSE 增量、只渲染 server 给出的可操作 gate |

## 验收与验证

在读取正文后插入流式字符及附件、完成或 gate 事件，验证父详情、恢复和子详情加后续增量与完整投影相符。
子会话轮询返回的水位不得越过本次事件，覆盖空日志、重连、压缩、回退和失败路径。

覆盖旧 detail JSON、DTO/TS 导出、gate request/resolve/terminal 投影、跨线程 interrupt 拒绝、刷新后
Steer/interrupt/gate 操作、resolve 与取消竞争、restart 单次收敛和正常 shutdown 幂等，并覆盖终态补写
失败时 finish/shutdown 不释放 active turn、不报告结算的故障路径。此变更涉及契约、
存储、并发与组合根，实施完成必须执行 workspace 测试、fmt/check/clippy、契约生成检查及真实浏览器刷新。

## 队列交付与项目归属（当前实现）

- 客户端对排队消息的同一次提交使用稳定的 request_id，服务在进程内有界去重。响应丢失后切换会话不得自动重发，显式重试可取回已接受的回执。两个相同文本的不同条目可以分别执行。
- 批量删除与项目移动必须在同一提交锁内核对项目归属。移动先完成则旧项目的清理应跳过此会话。
