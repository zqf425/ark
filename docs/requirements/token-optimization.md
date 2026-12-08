# ark token 消耗优化

## 状态

- **当前实现**：`ark-agent` 每个模型轮次都发送完整 history 与完整 tool schema；当前回合与跨回合重放
  共用同一个有界工具输出投影（`context::project_tool_output_with_ref`，16 KiB 预算、头尾保留，并带
  `tool_output item_id=<id> bytes=<full> omitted=<n>` receipt），超限区间可用 `read_tool_output` 按 item id
  分页重取；重放按 `(turn_id, round)` 分组、`round_index` 排序重建活回合发出的 assistant 行。
- **当前实现**：父回合 seed 分成稳定段（静态前缀 → 项目指令 → 重放历史）与 `ModelSeed.dynamic_tail`
  （skills、委派策略、memory、completion inbox、线程计划），后者由 reactor 追加在每个请求的最后，
  使上一回合的请求整体成为新请求的前缀。
- **当前实现**：每个模型轮次前执行确定性 checkpoint；动态 system 上下文受保护，不参与 checkpoint 折叠。
- **当前实现**：provider 原生 usage 已持久化并可投影到线程用量与 LLM round 诊断；另有粗粒度
  `ContextUsage` 请求构成估算（system/tools/messages/other），但尚无 request id、origin 级归因或失败请求关联。
- **本方案**：arkd 0.2.0 独立只读检视于 2026-11-29 返回 `VERDICT: PASS`，无未解决 P0/P1 findings；仍需用户检视，方可批准实现。本文不构成实现授权。
- **待决**：P2 的 schema 渐进披露、读取 memoization、memory 检索、图片策略与模型路由是否立项。

## 1. 背景与证据

### 1.1 历史基线

本次从旧 arkd 0.1.0 的 `GET /v1/debug/llm-rounds?limit=200` 取得 200 轮、7 个回合的有界样本：

| 指标 | 值 |
| --- | ---: |
| 输入 token | 38,500,056 |
| 输出 token | 52,851 |
| 总 token | 38,552,907 |
| prompt p50 | 203,266.5 |
| prompt p90 | 290,941 |
| prompt p95 | 300,519.25 |
| prompt max | 303,964 |
| 已知 cache 字段的轮次 | 156 / 200 |
| 已知轮次 cache hit | 26,159,744 |
| 已知轮次 cache miss | 1,392,819 |
| 已知轮次聚合 cache hit rate | 94.9449% |
| cache hit rate p90 | 0.9986610963557099 |

最大相邻 prompt 增量为 115,988 token（174,101 → 290,089）。该样本来自旧版本、非随机且缺少
provider/model 与请求构成，只能说明“大上下文与高缓存命中同时存在”，不能据此断言某一组件造成了增量。
P0 必须用当前版本重新测量。

### 1.2 当前请求链路

父回合 seed 的稳定段（`ModelSeed.messages`）顺序为：

1. 静态 `SYSTEM_PROMPT` 与 workspace system line；
2. project instructions；
3. durable history；
4. 当前用户消息。

`ModelSeed.dynamic_tail` 由 reactor 追加在每个请求的最后，顺序为：

1. active skill instructions 与 skill catalog；
2. delegation policy；
3. user memory；
4. child-completion inbox；
5. thread plan。

证据：`apps/arkd/src/wiring/turns.rs::parent_seed`、`apps/arkd/src/wiring/turn_common.rs`、
`crates/ark-agent/src/service/reactor.rs::request_messages`。`Reactor::request()` 每轮克隆 history、
追加 staged steering 与 dynamic tail，并附带完整 tool schema。当前回合工具结果与跨回合重放都经过
`context::project_tool_output`（`service/reactor/tool_batch.rs::append_tool_history` 与
`context/replay.rs::model_history`）。

现有主要上界：

| 内容 | 当前上界 |
| --- | ---: |
| project instructions | 32 KiB |
| active skill instructions | 默认 24,000 bytes |
| skill catalog | 默认 8,000 bytes |
| user memory | 4,096 字符 |
| completion inbox | 每回合 8 条，每条 detail 1,200 bytes |
| bash / web_fetch 输出 | 64 KiB |
| 通用工具输出 | 256 KiB，另有行数上限 |
| 当前回合与跨回合的模型可见工具输出 | 同一投影，16 KiB 预算（头 75% / 尾 25% + 省略标注） |

现有压缩已经覆盖完整请求预算，包含静态/动态 system、tool schema、steering、checkpoint、最近尾部、
framing 与 1024 token 安全余量；未知 provider window 使用 256,000 fallback。压缩不调用总结模型，
也不删除权威事件。证据：`docs/requirements/context-compaction.md`、
`crates/ark-agent/src/service/reactor/compaction.rs`、`crates/ark-llm/src/config/endpoint.rs:11-26,131-156`。

### 1.3 外部实践与本项目映射

- **稳定前缀与显式缓存**：减少重复计费与重复计算，但不减少请求中实际发送的 token。映射到静态
  system、稳定 tool schema 与 provider capability-aware cache control。
- **裁剪、删除、摘要分离**：模型可见投影可以裁剪；权威历史不能删除；摘要不能偷换原文。映射到
  durable tool output + 有界预览 + 按需重取。
- **artifact 外部化**：大块内容保存为可按范围读取的引用，而非每轮重复展开。本项目已持久化完整
  tool-returned output，可复用 `ToolCall.item_id` 作为引用，不新建第二份会话存储。
- **渐进披露**：skill/tool 目录与完整指令分离。映射到现有 skill resolution 与 tool registry，但首期
  不动态裁剪 schema，避免破坏缓存前缀与工具可用性。
- **作用域 memory 检索**：只检索与当前工作区/任务相关的条目。当前 memory 仅 4,096 字符，优先级低于
  工具输出与 schema。
- **模型路由与 Batch**：适合离线、低风险任务；不能替换唯一模型决策循环，也不能静默覆盖用户模型选择。
- **按成功任务成本评估**：优化目标为单位成功任务的输入 token/费用，同时约束成功率、延迟、重试、
  工具轮次与信息召回。

## 2. 目标、非目标与不变量

### 2.1 目标

1. 建立可重复、可归因的 token/费用基线。
2. 优先减少每个后续模型轮次重复发送的大块工具输出。
3. 保持可缓存前缀稳定，并在 provider 明确支持时使用显式缓存控制。
4. 用单一预算账本约束动态 system 与 history，避免一个组件挤爆压缩预算。
5. 所有优化以任务成功率不下降为前置条件。

### 2.2 非目标

- 不引入第二个模型决策循环或模型生成的摘要器。
- 不删除、改写权威事件/items，不建立另一份会话真源。
- 不全局删除重复 user/tool 消息，不删除 tool call arguments。
- 不把 cache hit 当作输入 token 减少，也不根据 prompt 大小伪造 cache rate。
- 不在 `ark-agent` 引入具体 provider、store 或工具实现。
- 不在 `ark-studio` 核心增加平台名称分支。
- 本阶段不改变用户选择的 provider/model，不执行实现、配置变更、push 或 PR。

### 2.3 不变量

1. `events.jsonl` 与现有 item projection 仍是会话权威；优化只改变模型可见投影。
2. 完整 tool-returned output 继续持久化；P1 的“完整”指工具现有截断契约执行后的返回值，不声称恢复
   已经被 bash/web_fetch/read 自身丢弃的原始字节。
3. 任何投影必须保留 tool call/result 配对、provider call id、工具名与 provider-legal history；P1 另为
   每次工具调用生成唯一 `ItemId`，不把可能重复的 provider call id 当作会话内对象身份。
4. 静态前缀的字节顺序不变；动态内容不得进入静态前缀。
5. 缓存 key 不包含当前用户输入、memory、plan、completion detail 或每轮变化内容。
6. 归因事实不得持久化原始 prompt、tool output、arguments、API key、完整 base URL 或原始 provider 错误体。
7. 预算不足时必须走现有 `ContextExhausted` 终态并给出具体预算原因，不得静默丢弃强制约束后继续调用模型。
8. 失败、取消与进程中断不得被补成零用量；没有原生 `Usage` 的请求在诊断中保持 `usage: null`。

## 3. 度量口径

### 3.1 主指标

- `input_tokens_per_success`：成功任务的输入 token 总和 / 成功任务数。
- `cost_usd_per_success`：仅当 provider 原生费用完整时计算；缺失时标记 unknown，不补零。
- `prompt_tokens_p50/p95`：按模型轮次统计 provider 原生 prompt tokens。
- `cache_hit_rate`：只使用原生 hit/miss；未知字段不参与分母，近似 rate 保留标记。
- `tool_rounds`：模型轮次、工具调用数与重复读取次数。
- `task_success_rate`：同一任务集的通过率，不以 token 下降抵消质量下降。

### 3.2 护栏指标

- 输出 token、p50/p95 延迟、transient retry、自动恢复次数。
- compaction 次数与 compaction 前后估算 token。
- `ContextExhausted`/预算错误次数。
- 工具参数非法、孤儿 tool result、重取越界/跨线程拒绝次数。
- 关键事实召回率、测试通过率与用户可见回归。

### 3.3 估算与真实值

`TokenEstimator` 继续保持唯一估算宿主，不每轮调用 tokenizer。P0 记录估算值与 provider 原生值两组数据，
用于校准，但不把估算值称作真实计费值。图片当前固定 1,600 token 的估算只作为保守占位；P2 再引入
provider-aware 视觉估算，未校准前不据此删除图片。

## 4. P0：请求归因与可重复 benchmark

### 4.1 请求身份、时机与来源

每次**逻辑模型调用**生成一个新的 `ModelRequestId`。HTTP retry 仍属于同一逻辑调用，不生成新 id。
`ark-agent` 必须先把 `ModelRequestStarted` 经 `SessionWriter` 持久化成功，再调用
`ModelClient::stream`；写入失败则不发起模型调用，避免产生无法归因的请求。

`Action::CallModel { round }` 已经携带轮次，但当前 `round_input()` 未消费它。P0 让 request facts、
retry 与 terminal 关联都使用该实际轮次；`round` 从 1 开始，在同一 turn 内单调递增。诊断不再仅靠
`Usage` 事件顺序猜轮次。

当前 `ModelSeed.messages` 把静态前缀、history 与动态尾部压平，无法可靠归因。P0 只改变内部装配，不改变
最终发给 provider 的消息顺序与内容：

- `ModelSeed` 改为有类型的 `static_system`、`history`、`dynamic_system` sections；
- dynamic section 带 `kind` 与 `mandatory` 标记，`apps/arkd` 提供内容与既有顺序；
- reactor 内部用 origin-tagged wrapper 保留来源，展开后仍是普通 `ark-ports::ModelMessage`；
- provider wire 不增加 origin 字段，P0 也不执行动态预算裁剪。

### 4.2 持久化请求事实

在 `ark-contract` 新增 `RuntimeEvent::ModelRequestStarted`。它是控制/诊断事件，不进入
`ThreadItem` projection。字段固定且有界：

| 字段 | 语义 |
| --- | --- |
| `request_id` / `thread_id` / `turn_id` / `round` | 逻辑调用身份与实际轮次 |
| `provider_id` / `model` | 调用时从 `ModelClient` 读取的快照，不读当前线程设置回填历史 |
| `estimator_version` | 估算规则版本 |
| `request_shape_bytes` | 紧凑 `ModelRequest` JSON 的精确字节数，不冒充 provider wire body 大小 |
| `prompt` | 互斥分段的估算 token，见下 |
| `images` | `part_count` 与 `base64_bytes`；只统计 `ModelImage.data` 的 UTF-8 字节，不声称像素或视觉 token |
| `cache` | 请求的 cache hint、key 指纹、breakpoint 数量；P0 的 effective capability 可为 unknown |
| `prefix_fingerprint` / `tool_catalog_fingerprint` | 静态前缀与规范化 tool schema 的固定长度哈希 |
| `history_boundary` | 当前 checkpoint item id；无则为空 |
| `tool_output` | 实际内联字节、已知的完整持久化字节、投影调用数与重取调用数 |

`request_shape_bytes` 用 counting writer 配合 `serde_json::to_writer` 计算，不生成完整 JSON 字符串或
第二份 base64 副本。跨回合重放已经丢失完整 output 时，`persisted_bytes` 必须为 `null`；P1 携带
item reference 后才能填精确值。

`prompt` 分段必须互斥且求和等于现有 `estimate_request` 总值：

- `static_system_tokens`：共享静态前缀的文本；
- `dynamic_system_tokens`：skill、project instruction、delegation、memory、completion、plan、omitted
  提示与 checkpoint system 的文本；
- `history_text_tokens`：普通 user/assistant 文本；
- `tool_call_tokens`：assistant tool call 的 id/name/完整 arguments；
- `tool_result_tokens`：tool result 文本、tool_call_id 与 name；
- `current_input_tokens`：当前 opening user 与 staged steering 文本；
- `image_tokens`：图片估算，与文本分段不重复；
- `tool_schema_tokens`：完整 schema catalog；
- `framing_tokens`：每条消息 4 token 与请求 3 token。

归因按 origin 逐字段拆分，不从 role 或内容前缀猜测。`tool_schema_tokens` 继续使用与
`estimate_request` 相同的紧凑 JSON 序列化口径。

### 4.3 Retry、失败与终态关联

当前 `TransientRetry` 没有生产者，也缺少 turn/round/request 关联。P0 增加内部
`ModelChunk::Retry { attempt, delay_ms, reason }`，由 `ark-llm` 在每次自动重试前发出；`ark-agent`
持久化现有 `TransientRetry` 事件，并 additive 增加 `turn_id`、`round`、`request_id`、`delay_ms` 与有界
`reason`。新生产者只写分类原因，不写原始 provider 错误体、URL 或响应头；旧 `message` 字段仅为兼容保留。

`Usage`、模型失败对应的 `TurnFailed`、模型取消对应的 `TurnAborted` 都增加可选 `request_id`。
非模型失败与旧日志保持 `None`。诊断按 request id 关联合法调用内的 retry 与终态，不再按时间窗口猜测。
进程在 request started 后、终态前退出时，该请求标记为 `incomplete`，不补成功、失败或零用量。

同一逻辑调用的 retry 共享一个 `request_shape_bytes`。该值只描述重发形状，不能乘以 attempt 冒充
provider 计费 token；重试是否产生费用仍以 provider 原生 usage 为准，缺失时标记 unknown。

### 4.4 诊断输出

`GET /v1/debug/llm-rounds` 改为以逻辑请求为中心的一行一次调用，并同步生成 TypeScript：

- `request_id`、`thread_id`、`turn_id`、实际 `round` 与调用时 provider/model；
- `started_at`、可选 `ended_at` 与 `outcome: succeeded | failed | aborted | incomplete`；
- 可选 request facts、retry 列表、cache hint 与 checkpoint 边界；
- `usage: Option<Usage>`；成功且有原生 sample 时填充，失败/取消/中断保持 `null`；
- 错误只保留有界分类与现有结构化 runtime error，不复制原始 provider 错误体。

旧日志没有 request started 时，仍按现有 `Usage` 边界生成兼容行：`request_id/request: null`、
`outcome: succeeded`、`usage: Some(...)`，不从当前 provider 设置推断。线程与 turn 的用量聚合继续只 fold
`RuntimeEvent::Usage`，不把请求估算或失败请求混入用量真源。

### 4.5 Benchmark harness

实现分两层：

1. **请求形状回放**：固定合成 thread/tool/history fixture，不调用网络，验证每种 variant 的请求构成、
   前缀哈希、投影合法性与估算总和。
2. **端到端任务集**：固定任务、工具环境、provider/model、temperature、max_tokens 与 git commit；
   记录 variant、成功判定、token、费用、延迟、重试、工具轮次、重取次数与召回结果。

harness 的原始输出放忽略的 `.tmp/benchmarks/`，不提交用户会话或凭据。每个优化独立成 commit，
A/B 使用同一提交基线与同一任务集。至少覆盖：

- 长 bash 输出与并行 read/search；
- 巨型 write/edit arguments；
- 多 skill + project instruction + memory + plan；
- checkpoint 后继续工具执行；
- 图片与 steer；
- provider 重试、模型失败与进程中断。

### 4.6 P0 验收

- 分段估算之和等于 `estimate_request`，且分类覆盖 tool arguments/results/images/schema/framing。
- 每个新逻辑模型调用在失败或成功前都有 request started；旧日志兼容且显示 unknown。
- 同一线程切换 provider/model 后，新旧轮次分别归属调用时快照；失败请求不出现零用量。
- retry、成功、失败、取消与 incomplete 都按 request id 关联，不依赖时间窗口猜测。
- 归因事件不含原始 prompt、arguments、tool output、凭据、完整 base URL 或原始 provider 错误体。
- benchmark 可重复输出同一组任务指标与变体摘要。

## 5. P1：收敛大输出、稳定缓存前缀、统一预算

### 5.1 工具输出投影与按需重取

#### 5.1.1 唯一调用身份与引用

当前 `ToolCallRequest`、`ToolExecution` 与 tool-role `ModelMessage` 都没有 durable item id；现有事件
item id 又由 provider call id 派生，而 provider 可能重复 call id。P1 在模型响应解析后、策略与分发前为
每次工具调用生成唯一 `ItemId`，并贯穿 request、execution、Started/Finished 事件与 model history。
provider call id 仍只负责 provider 侧配对，不再承担会话对象身份。

tool-role `ModelMessage` 增加仅限内部使用的 `tool_output` reference（`item_id` 与完整 UTF-8 字节数），
不序列化到 provider wire。跨回合重放从 `ThreadItem.item_id` 与完整 `ToolPayload.output` 填充；当前回合
从 execution 填充。旧日志继续使用现有 call-id fallback；若 fallback id 对应多个 item，则拒绝重取并返回
`ambiguous_legacy_item`，不猜测读取哪一个。

**已实现部分**：每次工具调用仍以 `tool_call:<call_id>` 派生 item id（`ToolCallStarted/Finished` 与
`ToolPayload` 使用同一派生值），活回合投影与重放因此得到相同引用；`ToolCallRequest` 尚未携带
独立 `ItemId`，唯一 id 与 `ambiguous_legacy_item` 检测仍属待实现。

#### 5.1.2 统一模型可见投影

**已实现部分**：`ark-agent::context::project_tool_output` 是唯一投影宿主，当前回合
（`append_tool_history`）与跨回合重放（`model_history`）都调用它，预算为 16 KiB 字节（与重放原有
预算一致，因此重放 token 不增加，活回合 token 下降），超限时在 UTF-8 边界保留头部 75%、尾部 25%，
写入 `tool_output item_id=<id> bytes=<full> omitted=<n>` receipt 与 `read_tool_output` 提示；完整 output
仍原样持久化。下文 2,000 token 预算、工具感知保留与 detail/ok/duration receipt 仍属待实现目标。

`ark-agent::context` 提供一个纯投影函数，当前回合与跨回合重放都调用它。输入包含工具名、完整
tool-returned output、`ok`、duration、detail、item id 与完整字节数；输出才是进入 history 的 tool result。

- 成功且输出不超过 **2,000 估算 token** 时原样内联，不额外添加引用或 receipt。
- 超过上限时最终投影内容（含 omitted 标记、receipt 与引用提示）仍不超过 2,000 估算 token。
- 默认在 UTF-8 安全边界保留头部 75%、尾部 25% 的 token 预算；工具感知策略只选择原始字节范围，
  不合成貌似完整的 JSON 或代码。
- 被截断或失败时保留有界 receipt：`ok`、duration、最多 512 UTF-8 安全字节的 detail，以及
  `tool_output item_id=<id> bytes=<full> omitted=<n>` 和 `read_tool_output` 提示。
- `bytes` 是完整 output 字符串的 UTF-8 字节数；`omitted` 是未被保留的原始字节数。生成的 receipt 与
  omitted 标记不计入原始 output 字节，但计入 2,000 token 投影预算。

工具感知策略如下：

| 工具形态 | 保留规则 |
| --- | --- |
| JSON | 保留外层头尾与可识别的键/数组边界；显式标记 JSON 不完整，不假装可解析 |
| search / grep | 保留头部/计数与首尾匹配行 |
| read | 保留行号与首尾行范围 |
| bash | receipt 优先，保留 stderr/exit 信息与 stdout 首尾 |
| 其他 | UTF-8 安全头尾 |

checkpoint 继续使用现有有界 typed 工具证据，不把完整 output 复制进 checkpoint。投影不改变工具自身的
64/256 KiB 执行输出上限，也不删除权威 output。

#### 5.1.3 `read_tool_output` 契约

**当前实现**：`ark-ports` 定义 `ToolOutputReader` / `ToolOutputRange`；`ark-store` 的
`SessionStoreToolOutputReader` 基于 `ToolCall` item projection 读取；`ark-tool` 提供 schema、参数校验与
范围渲染（`ReadToolOutputTool`）；`apps/arkd` 在父子工具集注入同一 reader。范围语义按下文 1–6 执行，
其中第 6 条的 legacy 歧义检测仍待实现（call-id fallback 目前是单值派生）。

新增只读 `read_tool_output(item_id, offset_bytes, max_bytes)`：

- `ark-ports` 定义线程作用域的 `ToolOutputReader`，返回 item id、完整字节数、实际范围、`next_offset`
  与 `truncated`；不暴露文件路径。
- `ark-store` 基于现有 `ToolCall` item projection 实现按 item id 的范围读取，不新建 artifact 真源。
- `ark-tool` 负责 schema、参数校验、UTF-8 边界与返回上限；`apps/arkd` 只注入 reader。
- 工具以 `ReadOnly` concurrency 声明，thread 归属来自 `ToolContext`，不接受调用方传入 thread id。

范围语义固定为：

1. `offset_bytes` 必须在 `0..=full_bytes` 内且落在 UTF-8 字符边界；越界或边界错误返回 validation error。
2. `max_bytes` 默认 8,192、硬上限 32,768；结束位置回退到不超过上限的字符边界。
3. 若首个字符本身放不进请求范围，返回 `range_too_small`，不返回无法前进的空范围。
4. `next_offset` 是实际返回区间结束偏移；`truncated = next_offset < full_bytes`。
5. `offset_bytes == full_bytes` 返回空内容、`next_offset == full_bytes`、`truncated == false`。
6. 跨线程、未知 id、非 ToolCall、非终态与歧义 legacy id 一律拒绝。rewind/delete 后旧引用通过现有 item
   projection 自然失效，不需要额外 artifact 生命周期。

`range_too_small` 与 `ambiguous_legacy_item` 是 `read_tool_output` 的工具错误 reason/detail，不新增全局
`ArkErrorCode` 变体，也不触发新的前端错误文案键。

`read_tool_output` 的返回也会经过统一 2,000 token 投影；模型需要更窄范围时应分页读取。benchmark 必须
把重取调用与新增模型轮次计入总成本，避免“省了历史 token，却多读了一整轮”。

### 5.2 Provider capability-aware 缓存

#### 5.2.1 能力配置与校验

在 `ark-ports::ModelRequest` 增加语义化 cache hint：

- `cache_key: Option<String>`：稳定 key；
- `stable_system_message_count: usize`：静态 system 前缀的消息数，用于保留 block 边界。

`ark-llm` 各协议 mapper 决定 wire 形态。能力配置分三档：`automatic`、`prompt_cache_key`、
`explicit_breakpoint`；缺省与未知都按 `automatic` 处理，不发送额外字段。该能力是 provider/model 属性，
不是看到 endpoint 名称就推断：

- `ProviderEntry` 与 `ProviderModelInventoryItem` 增加可选 capability；选定 model 的覆盖优先于
  provider 默认值，再回退到 `automatic`。
- `ark-provider` 解析选定 model 后写入 `ProviderConfig`；保存/加载时校验能力与 endpoint format 的组合。
- `prompt_cache_key` 只允许 OpenAI Chat/Responses；`explicit_breakpoint` 只允许 Anthropic Messages。
  不兼容组合是配置错误，不能静默降级。
- web 设置页与中英文 i18n 同步暴露三档能力及“未知不发送显式字段”的说明。

#### 5.2.2 稳定 key 与前缀边界

稳定 key 只由 provider id、model、endpoint format、工作区规范标识的哈希、静态 `SYSTEM_PROMPT`
版本/哈希、静态 workspace line 与规范化 tool catalog 指纹组成。默认不绑定 thread id，以允许同一工作区
的安全前缀复用；不得包含当前输入、memory、plan、completion detail、checkpoint 或每轮变化内容，也不得
包含 base URL、API key 或原始路径。诊断只保存 key 的固定长度指纹。

tool catalog 指纹使用规范化顺序与 compact JSON；动态 skill 指令不得重排静态工具块。Anthropic mapper
必须把静态 system 前缀保留为独立 text blocks，并在最后一个静态 block 设置 `cache_control`；动态
system/checkpoint 位于 breakpoint 之后。当前把所有 system 合并为顶层字符串的实现不能直接复用。
OpenAI Chat/Responses 只映射受支持的 `prompt_cache_key`。

request started 记录请求的 cache hint、key 指纹与 breakpoint 数量；P0 capability 未知时 effective mode
为 `null`，P1 从调用时 `ModelClient` capability 快照填充。缓存 hit/miss 仍只来自原生 `Usage`，不能从
请求形状推断。

显式 breakpoint 可能增加缓存写入成本，因此：

1. 先记录 automatic 基线，再逐 provider A/B；
2. 只有支持该字段且 benchmark 费用不升、hit rate 不降时才启用；
3. 不把 `previous_response_id` 纳入首期，避免引入有状态响应链与新的恢复语义；
4. 修改静态 `SYSTEM_PROMPT` 仍视为一次性 cache miss，并在提交说明中声明。

缓存 KPI 与 token KPI 分开：显式缓存不承诺减少请求 token，只承诺在可计费成本/延迟上产生可验证收益。

### 5.3 单一预算账本与动态 system 上限

扩展现有压缩预算，不另起第二套压缩状态机：

1. `apps/arkd` 只提供 P0 定义的有类型 dynamic sections、类别与 mandatory 标记；选择、省略和预算
   判断全部由 `ark-agent` 拥有，组合根不实现预算业务规则。
2. `ark-agent` 维护同一份请求预算账本，P0 的分段估算直接作为账本输入。静态 system、tool schema、
   当前输入、图片、framing 与 1024 safety reserve 先扣除。
3. 动态 system 总上限初始为 **24,000 估算 token**，上限只计算 section 文本；消息 framing 仍在统一
   `framing_tokens` 中扣除一次。现有各类别字节/字符上限继续保留。
4. 动态 system 按既有相对顺序与优先级装配：
   - 强制：已激活 skill instructions、project instructions、委派安全策略、当前 plan；
   - 可选：skill catalog、memory、completion detail。
5. 选择前为单条有界 omitted 摘要预留最多 128 token。可选类别按 skill catalog → memory →
   completion detail 的顺序整条/整组省略，直到动态文本与 omitted 摘要均落入预算；completion 组内
   优先保留最新结果。摘要本身计入动态预算。
6. 强制类别加 omitted 摘要仍超过 `min(24,000, provider 阈值 - 固定预算 - 1024)` 时，走现有
   `BudgetVerdict::ContextExhausted` 终态，并给出 `dynamic_system_budget` 原因；不新增
   `ContextBudgetExceeded` 错误码，不静默截断，也不调用已超限模型。
7. plan 使用 `ark-agent` 内的唯一纯渲染器，`apps/arkd` 与 checkpoint restate 共用。请求装配时，若当前
   plan seed 已包含 checkpoint restate 的规范化行，则删除重复 restate；若 restate 含更新的中途 plan
   行，则保留 restate，避免丢失当前回合的计划更新。
8. history 使用扣除动态预算后的剩余额度选择合法尾部；不降低现有 provider 阈值，不增加额外总结调用。

24,000 是首期上限而非观测结论。P0 上线后必须用真实分布复核；若强制类别经常触顶，应提示用户精简
project/skill/plan，而不是自动删除约束。上下文压缩仍只改变模型可见历史，权威事件不受影响。

### 5.4 P1 验收

- 巨型工具输出 fixture 的后续轮次输入 token 至少下降 20%；当前回合与跨回合重放使用同一投影规则，
  不产生孤儿 tool result，重复 provider call id 仍拥有不同 item id。
- 被截断输出的最终投影不超过 2,000 估算 token；小成功输出保持字节不变；失败 receipt 保留关键错误。
- `read_tool_output` 可精确重取被省略区间；offset、UTF-8 边界、range-too-small、跨线程、非终态、
  legacy 歧义、rewind/delete 后引用均有测试。
- 静态前缀与 tool catalog 指纹在动态尾部变化时保持不变；cache key 不含动态内容或敏感配置。
- 显式缓存只发送受支持字段；不兼容 capability 在配置层拒绝；A/B 费用不升、hit rate 不降。
- 动态 system 超过 24,000 时有确定性省略或 `ContextExhausted`；压缩后请求仍低于现有阈值。
- 端到端 A/B 预注册同一任务集与重复次数；任何成功→失败都阻断发布，同时报告成功率、p95 延迟、
  retry、工具轮次、重取次数与召回。初始门槛为 p95 延迟增幅不超过 10%、工具轮次中位数不增加超过 1；
  样本不足时只报告未知，不宣称质量不降。
- checkpoint、手动压缩、自动恢复、steer、并行工具批次、模型失败与进程中断的现有回归全部通过。

## 6. P2 候选（不随首期实现）

| 候选 | 前置条件 | 主要风险 |
| --- | --- | --- |
| 外部 MCP/plugin schema 渐进披露 | P0 证明 schema 是主要增量；core builtin 保持稳定 | 少一个工具导致失败；额外加载轮次反而更贵 |
| 只读结果 memoization | 以路径/范围/文件指纹为键，write/edit 立即使对应缓存失效 | 外部进程修改文件造成陈旧结果 |
| memory 作用域检索 | memory 条目与任务量显著增长；先做工作区/tag 过滤 | 漏掉关键偏好；检索索引成为新真源 |
| 图片去重与视觉估算 | 记录 dimensions/bytes，按 provider 规则校准 | 删除后续轮次图片会丢失视觉 grounding |
| 便宜模型路由 | 用户显式选择策略；固定任务集证明质量不降 | 静默降模破坏用户预期 |
| Batch 离线任务 | 非交互、可等待、失败可重跑 | 延迟与交互语义不兼容 |

P2 各自需要独立需求设计与 benchmark，不因为“行业常见”直接合入。

## 7. 交付顺序

1. **P0 归因**：契约、agent 事件、diagnostics 投影与 benchmark；不改变模型可见内容。
2. **P1-a 输出投影**：统一投影、`read_tool_output` 与 store reader；先验证大输出任务集。
3. **P1-b 缓存前缀**：语义化 cache hint、协议 mapper 与 capability 配置；逐 provider A/B。
4. **P1-c 预算账本**：动态 system 上限、plan 去重与明确预算错误。
5. **P2 评估**：只有 P0/P1 数据证明剩余增量值得做时立项。

每个阶段独立提交、独立验证、独立回退；不把缓存收益与 token 收益合并成一个宣传数字。

## 8. 测试与回退

- 单元：估算分段求和、origin 归因、request id/retry/终态关联、失败请求零用量防护、UTF-8 投影、
  工具感知保留、重复 call id、范围读取、缓存 key 稳定性与 capability 校验。
- 集成：provider-legal history、compaction、手动压缩、自动恢复、steer、并行工具、重启、进程中断与
  rewind/delete；旧日志 fixture 继续生成兼容诊断行。
- 契约：修改 `ark-contract` 后运行 `cargo test -p ark-contract --lib ts_export`，提交生成的
  `web/src/generated`，再重跑并确认没有未提交差异。
- 质量门禁按改动范围执行；涉及契约/存储/并发/组合根时运行 `cargo test --workspace`，默认排除桌面宿主。
- 回退以独立 commit 为单位；不删除已产生的权威 request facts，diagnostics 对旧事件保持兼容。

## 9. 主要风险与缓解

| 风险 | 缓解 |
| --- | --- |
| 重取工具增加模型轮次，抵消 token 收益 | 仅大输出使用引用；benchmark 同时统计轮次与成功成本 |
| 头尾投影遗漏中部关键证据 | 工具感知策略 + 按需重取 + 召回护栏 |
| 重复 provider call id 导致错误重取 | 每次调用唯一 ItemId；legacy 歧义显式拒绝 |
| 显式 breakpoint 增加缓存写入费用 | capability gate 与逐 provider A/B |
| gateway 不支持显式 cache 字段 | 显式 opt-in、format 校验、未知不发送 |
| 动态 system 限额误删约束 | 强制/可选分级；强制超限走 ContextExhausted |
| retry 产生费用但无原生 usage | 记录 retry 与请求形状；费用保持 unknown，不估算补零 |
| 估算误差导致错误压缩 | 保留现有 1024 safety；持续用原生 usage 校准 |
| 缓存 key 泄漏工作区/线程信息 | 只存指纹；不存原始 prompt 或凭据 |
| 历史模型归属错误 | 请求时快照；旧日志 unknown，不回填 |

## 10. 受影响模块

- `ark-common`：`ModelRequestId` newtype。
- `ark-contract`：request/retry/terminal wire、请求中心诊断 DTO、cache capability 配置。
- `ark-agent`：typed seed origin、事实发射、统一工具输出投影、预算账本。
- `ark-ports`：cache hint、tool output reference 与 `ToolOutputReader` 边界。
- `ark-llm`：retry chunk、provider capability 与协议缓存映射。
- `ark-provider`：选定 model 的 cache capability 解析与配置校验。
- `ark-tool`：`read_tool_output` schema/范围渲染。
- `ark-store`：基于现有 ToolCall projection 的范围读取。
- `ark-server`：diagnostics 关联与 benchmark 表面。
- `apps/arkd`：typed dynamic sections、稳定 cache key 输入、reader 注入；不实现预算选择规则。
- `web`：生成类型、provider cache 设置与中英文 i18n。

## 外部实践来源

- [Anthropic Prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)
- [OpenAI Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching)
- [LangGraph Memory](https://docs.langchain.com/oss/python/langgraph/memory)
- [Claude Code Skills](https://code.claude.com/docs/en/skills)
- [LlamaIndex Token Counting](https://developers.llamaindex.ai/python/framework/module_guides/observability/callbacks/token_counting_migration/)
- [Anthropic Batch](https://platform.claude.com/docs/en/build-with-claude/batch-processing)
