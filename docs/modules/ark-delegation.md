# ark-delegation 模块设计

## 职责与边界

`ark-delegation` 管理子代理的队列、并发槽位、运行记录、abort/steer 句柄和父子活动事件。
它不拥有模型循环；`ChildTurnExecutor` 由 `arkd` 实现并复用 `ark-agent::Reactor`。

子代理的运行上下文由父会话继承：工作空间、Provider、模型和权限默认采用父会话该轮生效的设置；
`delegate_task` 明确给出的 Provider、模型或 `autonomy` 权限覆盖优先，但覆盖后的权限不得高于
父线程生效权限（组合根校验，越权直接结构化报错）。工作空间不接受模型指定，
始终由父工具上下文传入。首次派发与续跑均在持久化排队记录前通过 `ChildTurnExecutor::bind_child`
解析有效的供应商、模型和权限上限，写入本次记录，不复制认证凭据。进入执行阶段重新校验当前权限，
即使父会话后来放宽授权，已经派发的子任务也不随之放宽。交互审批沿用派发回合的通道，父回合结束后，本次执行仍需审批的操作一律拒绝。
运行时重启时，遗留的排队和执行中记录会收敛为失败，旧任务不会自动恢复执行。
用户之后通过 HTTP 明确续跑属于一次新执行，无活动父回合时按 `on_unattended` 处理。

派发模式默认不阻塞主会话：`subagents.default_background`（Hot，默认 `true`）让 `delegate_task`
在模型未显式传 `background` 时走 `delegate_background`，父回合立即继续；完成摘要经持久
`child_completed` 通知与收件箱回传父线程。模型显式 `background: false` 保持前台等待结果契约，
HTTP resume 仍走后台结果通道。该默认只改派发入口，不改变并发预算、记录与取消语义。

## 分层上下文压缩

当前实现将运行配置和 system 指令保留为永久层；最近消息保留为高保真层；被压缩区间会生成
确定性 checkpoint，提取 `Goal:`、`Constraint:` 和 `Decision:` 事实。checkpoint 同时注入当前
模型窗口、以 Notice 写入事件流，并在后续回合回放为 system context。原始事件和 items 日志不删除，
作为冷历史保留；手动 `POST /v1/threads/{id}/compact` 也会创建同一类型的 checkpoint。

## 生命周期与存储

子任务状态为 `queued`、`running` 或终态。权威记录追加到父会话的
`children/runs.jsonl`；`children/index.json` 仅是可重建投影。v1 最大深度为 1，子任务
工具集不得包含 `delegate_task`。

父回合中断不代表子任务被遗弃：运行时必须显式取消**该回合启动的**子任务、等待/兜底落终态。
仅在目标活动回合接受中断后触发。`prepare` 在目录和 `runs.jsonl` 写入之前就登记取消句柄，
独立准备任务一直持有执行权，直到调用方确认接收。若委派工具在持久化期间或结果交接前被丢弃，
准备任务将已入队的子任务落为中止，并仅回收本次句柄。`prepare_resume` 与 `destroy_child` 在同一 `known`
临界区内检查并写入 `deleted`，避免续跑复活正在删除的记录。运行句柄记录本次执行的父回合 ID，续跑按本次请求重新绑定。
取消时选中匹配的句柄快照，避免旧执行的操作命中新句柄。仅当取消令牌和更正队列均属于本次
执行时才复用已登记句柄，启动时直接把该句柄交给 worker。HTTP 手动续跑的控制标识独立于原父回合，
持久记录仍指向最初派发它的回合。
更早回合留下的后台子任务不因后续父回合中断而被取消。队列满、执行失败、
持久化异常都只影响该子任务，不得毒化后续队列。并发槽从释放者通过 `oneshot` 消息转移给等待者，
等待任务在 send 成功后被取消也会由接收端 drop 归还槽位；发送失败的槽位由释放者继续转交。
排队取消时，先释放等待接收端，再写入终态和发布完成通知，避免通知重试期间接走空出的槽位。
查询等待数或队列看似已满时清理已关闭的接收端，已取消的任务不占排队额度。
每次执行捕获自己的 `RunningChild` 句柄，旧 run 的 panic、取消或 `RunSlot` drop 只删除仍指向该句柄的
map 项，不得误删同一 child 后续 resume 安装的新句柄。resume 持久化请求中的 provider/model/autonomy
有效覆盖，后续 hydrate 与执行都从该记录恢复。
续跑登记时原子替换 `known` 中的记录，保留原记录供绑定或落盘失败时回滚。启动恢复时，
前台终态直接移入 `known`，后台终态为补发检查保留副本，遗留活动记录只登记收敛后的终态。

resume 向同一个子代理追加新消息。HTTP `POST /v1/child-runs/{id}/resume` 要求非空 `text`，
空消息按 `ValidationError` 拒绝。`ChildRunRecord.prompt` 始终保存本次指令。已启动过的子任务由
[arkd](arkd.md) 重放子会话，执行器只接收本次新消息。

首次排队即中止的任务还没有写入用户消息。续跑取得槽位后、写入 `running` 前，运行时按 child id
检查父会话的 `children/runs.jsonl`。仅当首条记录是初次派发的 `queued`、从未出现 `running` 或
`completed` 且子会话没有 `UserMessage` 时，才将首条记录的原任务作为上下文放在新指令前，一起交给
执行器，明确以新指令为准。反复排队中止或重启仍取初次派发的任务，跳过中途撤销的指令。原任务缺失、
为空或与新指令相同时只发送新指令。

`ChildRunRecord.notify_parent` 持久化结果回传模式：后台派发和 HTTP resume 为 `true`，同步前台派发为
`false`；旧记录缺省按 `true` 恢复。只有 `notify_parent=true` 的后台终态记录写入后，运行时才向父线程
发布带稳定通知 ID 的 `child_completed` 事件，供 SSE/UI 和后续主线程收件箱消费。前台最终答案已经由
工具结果返回当前父模型，不再进入 completion inbox，避免重复汇总。启动 hydrate 在接收新任务前按父线程复用最新运行记录，
每个有待检查终态的父线程一次读取已发布 ID 并补发缺失通知。正常运行期间仍逐次复核最新权威记录。
去重探针只经
`replay_child_completion_events` 的窄投影扫描父线程的完成词汇（`child_completed`/
`child_completion_acknowledged`），既避免重复投递，也避免为匹配一个事件克隆整条转录。探测或
`sink.publish` 遇到瞬时 store 错误时，本进程先执行，失败后按 100/400/1600ms 依次等待再重试，最多 4 次；
权威记录不匹配或通知已发布则立即返回。完成通知的重试发生在并发槽位和控制句柄释放之后，
已结束的 child 不得继续占槽或表现为仍可 abort/steer。不再只能等重启 hydrate。事件持久化成功后
还会向进程内 broadcast 通道发送父 thread id；该通道只负责唤醒 server supervisor，丢失或 lag 时由持久
inbox 扫描恢复，不能成为通知真源。

## 验证

覆盖并发门、队列上限、取消排队时释放额度和通知阻塞期间的槽位转交、排队任务删除保护、
abort/steer、终态写入失败和进程重启后的 hydrate。

## 回退时的通知（当前实现）

子活动和完成通过 publish_child 携带派发回合 ID，持久化宿主对已回退的回合返回 false。实时发布和重启补发共享该裁决，只有实际落盘的完成事件才唤醒父会话。
