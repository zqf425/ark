# 模型上下文压缩

## 状态

- **当前实现**：`ark-agent` 在每个模型轮次前执行确定性 checkpoint；`ark-server` 提供与活动回合互斥的
  手动 `/compact`；`arkd` 从最新持久 checkpoint 重建下一回合历史。
- **当前实现**：完整请求预算保护动态 system 上下文，按 token 与消息条数选择合法尾部，checkpoint 保留
  typed 工具证据与有界用户请求，并以 durable marker 防止来源混淆。
- **当前实现**：token 估算按回合内 provider `prompt_tokens` 直接取比值校准（不做平滑）；预算装不下请求的
  尾部时，才在 checkpoint 提取之后对过期成功工具结果做有界微压缩，最近 3 条工具结果与失败结果保持原文；
  `compaction_completed` 记录前后估算、最近实际 prompt token、校准系数和微压缩数量。
- **当前实现**：每个产生正 prompt token 的成功请求追加 `context_usage`，由同一 `TokenEstimator` 输出
  system/tools/messages/other 四个互斥估算桶；线程 usage 快照保存最新构成及其 seq，前端分离展示真实
  token 占用与估算构成，不再用渲染字符数冒充上下文 token。
- **当前实现**：provider 明确拒绝上下文超限时，每回合最多强制压缩重试一次，并把估算倍率抬到触发阈值；
  provider 保存时拒绝 `max_tokens >= context_window_tokens`，未声明窗口仍使用显式 256K 兜底并在运行时告警。
- **待决**：跨回合/跨 provider 的校准倍率持久化、手动压缩的完整请求规划、模型生成的语义摘要、
  跨会话历史检索和计划行来源标记。

## 目标与不变量

1. 压缩只改变模型可见历史，不删除权威事件；存储层物理日志压缩仍由 `ark-store` 独立负责。
2. 项目指令、skill、用户 memory、委派策略、完成收件箱和持久计划等动态系统上下文不得被 checkpoint
   折叠；它们仍不进入 prompt-cache 静态前缀。
3. 自动压缩后的完整请求估算必须低于触发阈值，并为估算误差保留 1024 token 安全余量；工具 schema、
   system 前缀、保护上下文、staged steering、checkpoint、计划重述、最近尾部、消息与请求 framing
   都必须计入同一预算。
4. 最近尾部按 token 预算和消息条数上限共同约束，切分保留完整 tool call/result 配对，不产生孤儿结果。
5. checkpoint 保持零额外模型调用；摘要失败、空摘要和摘要模型费用不属于当前实现的失败路径。
6. 微压缩只在预算装不下请求的尾部时执行，且必须晚于 checkpoint 提取：它只缩短过期成功工具结果，
   保留最近 3 条工具结果与全部失败结果，不拆散 tool call/result；原始输出仍只由权威事件日志保存。
   先缩短会让保留尾部指纹失配并让 typed 证据摘要到截断标记。
7. token 校准只使用正 `prompt_tokens`，忽略小于 1024 token 的低信息量请求，倍率限制在 `0.25..=4.0`，
   防止异常 usage 破坏上下文门禁；倍率取实测比值而非平滑值，启发式误差是系统性的。
8. 每次压缩都必须落持久 checkpoint 边界，不存在只微压缩不留边界的路径。
9. 手动压缩不得与活动回合并发；在 `workspace_gate` 内取得 `TurnRegistry` 压缩预留位后即释放 gate，
   预留位同时阻止新回合与第二次压缩，磁盘 I/O 不持 gate。

## 压缩流程

1. 分离静态 system 前缀、动态保护 system 消息、可折叠对话和最近尾部。最新 checkpoint 之前的全部非
   generated system 行和其后的全部普通 system 行保持原样；旧 checkpoint 与计划 seed 进入摘要来源，
   旧计划 restate 不重复保留。
2. 以最新 durable checkpoint 为边界，只把其后新增的原始消息与旧 checkpoint 链式吸收。checkpoint 同时
   摘要当前保留尾部并记录已摘要尾部条数与指纹，仅当原始尾部仍存在且指纹匹配时跳过它们，避免旧尾部
   重复计数，也避免跨回合误跳过新消息。
3. 从完整请求中扣除固定开销，先预留最小合法尾部，再按剩余预算裁剪 checkpoint，
   最后在消息条数上限内选择最大合法尾部。
   不能以孤立 `Tool` 结果开头，必要时回退到声明调用的 assistant 行。
4. 尾部不足以装下最小 checkpoint 时停止压缩并交由预算状态机返回 `ContextExhausted`，不得继续调用
   已超限的模型请求。
5. 先从未改动的历史提取 checkpoint 并选定合法尾部；只有预算装不下请求的尾部时，才对可折叠区执行微压缩：
   超过 512 字符的过期成功工具结果保留有界头尾并标注原文仍在事件日志，最近 3 条工具结果和失败结果不裁剪，
   随后重新选择尾部。微压缩始终伴随一次完整折叠，不存在只缩短不留边界的路径。
6. checkpoint 摘要可折叠消息，按用户请求 → 结构化事实 → 未解决失败证据 → 工具证据 → 标识符 →
   已解决历史失败的优先级裁剪；旧成功工具结果离开尾部后外化为有界证据，不复制完整输出。
7. 重建历史并重新估算完整请求；只有仍超限的压缩才消耗 `max_compactions`。provider 返回上下文超限错误时，
   每回合最多额外触发一次强制压缩重试，同时把估算倍率抬到触发阈值，第二次同类错误直接终结。
8. 自动压缩持久化带 `ContextCheckpoint` 标记的 Notice；手动压缩使用相同历史投影与 checkpoint 提取
   规则，按当前 provider 阈值约束 checkpoint。手动路径不预知下一回合的工具 schema 与动态 seed，因此
   完整请求预算仍由下一回合的自动压缩负责。

## 信息保真

- 用户单行超长时保留有界头尾并标记截断，不整条丢弃；失败诊断同样先稳定截断再去重/计数，
  去重键使用该截断形式，超长错误不会从 checkpoint 消失。
- checkpoint 保留 typed 工具证据：工具名、`path`/`file`/`command`/`query`/`url`/`pattern`/`cwd`
  等标量参数；JSON 对象保留状态/计数/路径等摘要字段，JSON 数组保留条数与首元素摘要（只解析不超过
  64 KiB 的载荷），测试输出保留汇总行，diff 保留文件与 hunk 头，普通文本保留首尾行。是否算失败结果只看
  首个非空行。工具原始 JSON 不再二次扫描进标识符段，避免重新复制大载荷。
- 结构化事实、失败证据、工具证据和标识符按最近优先保留；用户请求继续保留最早目标与最新请求。
  相同工具签名的失败若随后成功，移入 `[resolved failures - historical]`，不再要求模型重复规避。
- 计划 seed 原样保护，同时进入 checkpoint；回合内生成计划 restate，避免未完成待办随历史折叠消失。
- checkpoint 身份只使用 `ItemMarker::ContextCheckpoint`，普通 Notice 或工具输出中的同前缀文本不能
  伪装 checkpoint。
- 已持久化 checkpoint 中的原始消息不再重复计入失败证据；手动重复压缩不会虚增复发次数。

## 手动压缩并发

1. handler 解析线程 id 后调用 `service::compaction::ensure_checkpoint`，不在 HTTP 层执行历史编排。
2. service 短暂持有 `workspace_gate`，通过 `TurnRegistry::reserve_compaction` 检查活动回合和已有压缩，
   冲突返回 `Conflict`，成功取得 RAII 预留位后立即释放 gate。
3. 读取线程 provider 配置、全部 durable items，生成并持久化 marked checkpoint；成功、失败和取消路径
   都由预留守卫释放线程。

## 验收

- 巨型工具 schema、超长 system 前缀和巨型最近工具结果下，自动压缩要么得到低于阈值的完整请求，
  要么明确返回预算耗尽，不出现压缩后继续超限调用。
- 长回合内多次压缩后，项目指令、skill、memory、委派策略和计划仍原样可见。
- 并行工具调用与连续结果不会产生孤儿 tool result。
- 手动压缩遇到活动回合或另一次压缩返回 conflict；新事件不会在下一轮被静默跳过。
- 同一失败证据跨多次自动压缩不重复计数；工具输出伪造 checkpoint 前缀不会被吸收。
- 仅存在于工具参数中的文件路径和命令可进入 checkpoint；超长单行用户请求不会完全消失。
- 手动 checkpoint 与自动历史投影保持 User/Assistant/Tool 角色，非终态工具调用不回放，工具输出按
  UTF-8 边界有界截断。
- 微压缩只在尾部装不下时执行，保留最近 3 条工具结果与全部失败结果，压缩后历史仍满足 tool call/result
  配对；尾部装得下时任何工具结果都不被截断，且每次压缩都落持久 checkpoint 边界。
- provider 实际 prompt token 一次读数即校准后续估算；压缩事件包含前后估算、最近实际读数、校准系数和
  微压缩数量。
- 成功请求的 `context_usage` 四桶之和等于该次门禁估算，且在正 usage 之后落盘；usage 快照可恢复最新构成，
  旧响应不能覆盖更新 live 构成；前端不把 reasoning 或渲染字符数计入模型上下文。
- 上下文超限错误只触发一次强制压缩重试并抬高估算倍率；provider 输出预留不小于已知上下文窗口时保存校验失败。
- 成功结果内含诊断行时工具证据仍保留；JSON 数组结果保留条数与首元素摘要。
- 最新结构化事实、失败和工具证据优先于旧证据；失败后同签名成功调用将失败标记为已解决。
