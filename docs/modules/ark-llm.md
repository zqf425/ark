# ark-llm 模块设计

## 职责与边界

`ark-llm` 适配模型 endpoint、流式协议、usage 解析、重试与消息修复，并实现
`ark-ports::ModelClient`。它还规范化显式请求的 provider model catalog；不承载 provider 配置的持久化管理，
该职责属于 `ark-provider`。

## 实现约束

- endpoint format 在入口只路由一次到 provider family；禁止在巨型函数中堆叠格式分支。
- SSE 帧解析、增量拼接、重试、usage 与消息/工具参数修复各有唯一实现。
- 流必须逐块消费，不能为长响应无界缓冲。
- 阶段超时只约束「等响应头」与「等下一帧」的静默，不约束整个回合。默认上限为内置
  `DEFAULT_PHASE_TIMEOUT`（120 秒）；组合根可按 live tuning 的 `model_phase_timeout_secs`
  （0 即使用内置默认）通过 `HttpModelClient::with_timeout` 收窄或放宽，每个回合重建客户端，
  因此该值 Hot 生效。provider 发出终止帧
  （`[DONE]` / `message_stop` / `response.completed`）即视为回合结束：pump 立即收尾，不再等
  EOF，否则保持连接的服务端会把已完成的流误判为超时并触发重复请求。终止帧之后到达的字节不得
  发布。收尾时 `StreamAccumulator::finish()` 补发的 tool-call chunk 必须同样转发到 sink，使
  `ModelResponse.tool_calls` 与事件流一致；未发终止帧就 EOF 的流直接失败，不补发未完成的 tool call。
- `cache_hit_rate` 只能读取原生 hit/miss 后计算，不能由 prompt token 猜测。OpenAI 家族在供应商
  未报原生 miss 字段时，可用 `prompt - hit` 代数补全未命中数（brgroup_bl、Nvidia、openrouter
  实测均只报 `cached_tokens`）；同一 usage 对象把 image/audio token 从 prompt 中拆分单独上报
  时（`prompt_tokens_details` / `input_tokens_details` 内含 `image_tokens` / `audio_tokens`），
  余数可能含不可缓存的计费 token（部分网关把图片排除在 `prompt` 之外），此时仍推导该对但必须
  经 `with_cache_approximate` / `mark_approximate` 打上近似标志，展示层以"≈"呈现——带图请求
  的缓存可见性优先于精确性；显式为零的 image/audio
  计数（如 brgroup_bl 的 `image_tokens: 0`）不构成拆分，推导继续生效且不带标志。
- 传输 client 由调用方注入。组合根在 `ark_http::transport_client` 成功时提供受管连接池，
  失败时通过 `HttpModelClient::with_transport` 或 `ModelCatalogClient::with_transport` 注入
  `None`。缺少连接池时发起请求前返回 `RuntimeUnavailable`，不在传输层重试。
  `ModelCatalogClient::default` 默认离线。供应商探测通过 `probe_client` 共享目录传输策略。
  传输未就绪时不能创建临时客户端绕过配置。
- model catalog 解析远端显式返回的 context/modalities 元数据，以及 `max_completion_tokens` /
  `max_output_tokens` / `max_tokens` / `top_provider.max_completion_tokens` 中的输出上限
  （`max_output_tokens`，缺失即 unknown）。上下文窗口按 `context_length` / `context_window` /
  `context_window_tokens` / `max_context_length` / `max_model_len` / `max_input_tokens` /
  `max_input_length` / `limits.context_length` / `top_provider.context_length` /
  `metadata.context_length`，以及 HuggingFace Router 的 `providers[].context_length` 逐项嗅探；
  `max_tokens` 只作输出上限，即使同一行同时给出也不得当作窗口（antdigital 2026-12-15 实测：81 条
  模型中 46 条有 `max_input_tokens`、40 条有 `max_tokens`，后者是远小于窗口的输出上限）。识图按
  `supports_vision` / `supports_images`（workbuddy 网关实测形状）/ `capabilities.vision` /
  `supports_image_in` 与 `input_modalities` /
  `modalities.input` 中的 `image` 判定。models 行的展示名读 `name`，缺失或空白时回退 `display_name`
  （antdigital 81/81 行带 `display_name`）。通用 `/models` 只有 id
  时能力字段仍是 unknown（导入对话框另做 256K 兜底，不在本层猜测）；上游不发布任何模态字段时识图同样
  是 unknown，不得由模型名推断（antdigital 的 `capabilities` 恒为 null、`/v1/model/info` 404，故其
  识图能力在 arkd 侧无法获知）。GET 请求 10 秒超时、响应最大 1 MiB、
  模型最多 500 个，错误不得回显可能携带 query secret 的 URL。
- 目录分页为游标式，且只在远端主动声明时才进入：**首次请求不带任何 query 参数**，与单页供应商的
  既有请求逐字节一致，避免严格网关因未知 query 参数报 400（`config::url::model_catalog_url` 的语义
  也因此不变）。仅当响应顶层出现 `has_more: true` 且能取到游标（`last_id`，缺失时回退本页最后一个
  模型 id）时才续页，续页带 `after_id=<cursor>` 与 `limit=100`（antdigital 实测默认页仅 20 条且
  `has_more: true`，`limit` 上限 100，游标参数为 `after_id`），追加参数走 `RequestBuilder::query`
  以保证落在既有 query 段内而不是 fragment 之后。整趟遍历受页数上限（5 页）、`MAX_CATALOG_MODELS`
  与**累计**响应字节 `MAX_CATALOG_BODY_BYTES` 三重约束，各页条目并入同一个按 id 去重的 map，输出仍
  按 id 排序。续页失败（非 2xx、字节超限、JSON 不合法）或游标不前进（与已用游标重复、本页 0 条）时
  立即停止并返回已收集的模型，不得整体报错；只有首页失败才沿用既有语义返回带 `upstream_status`
  的错误。
- 目录 URL 与聊天 URL 共用同一版本段规则（`config::url::model_catalog_url`）：已带 `v1`/`v2`/`v4`/`V1` 等
  版本段（含 `/api/paas/v4` 这类网关前缀）的 base 直接追加 `models`，`/beta` 与聊天一样提升为 `/v1`。
  禁止在目录侧单独判 `ends_with("/v1")`，否则聊天可用而目录 404。非 2xx 响应必须带
  `upstream_status`，使 401/403 与 404 在设置页可区分。
- provider 配置的 `custom_endpoint` 是整 URL 逐字模式：设置后请求不再追加任何 provider family 路径，
  URL 原样使用（仍受脱敏与错误处理约束）。
- 自定义 provider header 可以补充请求，但不得覆盖 endpoint family 的认证、版本或 content-type 头；POST 的
  `Content-Type: application/json` 仅由 HTTP 请求构造器写入一次，避免严格网关因重复同名头而拒绝解析 JSON。
- Chat、Responses 和 Anthropic 传递工具名称、说明及参数。Responses 将独立说明放在扁平
  function 的 description 中。无说明时沿用原形状，不把说明写入参数属性。
- assistant 侧 `tool_calls`（`ark_ports::ToolCallRef`）按 endpoint family 序列化为原生 wire 形状：openai chat
  用 `tool_calls` 数组（arguments 为 JSON 字符串），anthropic 用 assistant content 的 `tool_use` block，
  openai responses 在 assistant 项后展开为独立 `function_call` 项。旧 JSON 无该字段时行为不变；
  `repair_messages` 的孤立 tool 结果丢弃规则继续生效。
- 用户消息的 `images`（`ark_ports::ModelImage`，mime + 裸 base64）同样按 family 序列化：openai chat 为
  `content: [{type:"text"},{type:"image_url",image_url:{url}}]` 部分（data URL 由共享的
  `common::data_url` 构造），openai responses 为 `input_text`/`input_image`，anthropic 为
  `image` + `source.type=base64` block。`images` 为空时 wire 形状与纯文本消息逐字节一致。

## 推理强度映射（reasoning_effort）

线程运行时覆盖 `reasoning_effort`（`off|low|medium|high`）经 `ProviderConfig.reasoning_effort` 传入
`ModelRequest`，由各协议 mapper 决定线上形状：Chat Completions 用 `reasoning_effort`（`off` 与未设置
都不发送，API 无强制关闭开关）；Responses API 用 `reasoning: { effort }`（同前省略 `off`）；Anthropic
Messages 无 effort 旋钮，三档映射为固定 thinking 预算（2k/8k/16k）并保证 `max_tokens > budget`（不足
时自动抬到 budget+4096），`off` 发送显式 `thinking: {type: disabled}`——这是唯一能强制关闭已默认开启
思考的协议。

## 重试策略（common/retry.rs，唯一实现）

`HttpModelClient::stream` 在**任何模型输出进入 sink 之前**对瞬时失败重试；已发布过增量的失败
不重试（重放会复制文本）。`published` 状态逐帧累积，role-only、ping 等不产生 chunk 的帧不会
清除它，因此这些静默帧之后的流内错误或 EOF 仍保持终态。默认预算：

- 失败分类：`429` 为 `RateLimited`；`408/409/425/5xx` 与传输错误（连接/超时/请求构造外错误）
  为 `Transient`；其余 4xx 为 `Permanent`，永不重试。
- 默认 `RetryPolicy`：初始请求 + 3 次重试（`max_attempts: 4`），指数退避基数 500ms，
  上限 30s（抖动**前**的基数上限；±25% 抖动后实际可达约 37.5s）；
  `RateLimited` 另有 1s 下限，避免高频打网关。
- **Retry-After 优先**（RFC 9110 §10.2.3）：`429`/`5xx` 响应带 `Retry-After`（秒数或 HTTP 日期）
  时以该值为准，上限 30s（同样为抖动前基数，±25% 抖动后约 37.5s）——错误的网关配置不能把回合拖住几分钟。
  秒数为 0 的 `Retry-After` 视为未提供，回退指数退避而非绕过 1s 限流下限（仅采纳 >0 的
  `retryAfterMs`）。
- **抖动 ±25%**（`jittered`，SplitMix64 确定性伪随机，盐为墙钟纳秒 ⊕ 尝试序号）：并发回合
  撞到同一限流窗口时错开重试，不引入随机数依赖。
- 每次重试前 `tracing::warn!` 记录 provider/model/失败类别/尝试序号/延迟，运行时可在日志
  观察 429 频次；本层无取消令牌，退避期间不可中断（回合中断在 reactor 层生效）。
- 纯函数（`delay`/`should_retry`/`parse_retry_after`/`jittered`）与 HTTP 循环分离，全部单测覆盖。

## 待审计划：显式缓存控制

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划为 `ModelRequest` 增加语义化 cache
hint，由各协议 mapper 按选定 model 的 capability 映射 `prompt_cache_key` 或显式 breakpoint；能力与
endpoint format 不兼容时拒绝配置，未知不发送额外字段。Anthropic 需保留稳定 system block 边界。重试前
增加有界 `ModelChunk::Retry`，供 agent 持久化 request id 关联，不暴露原始 provider 错误体。缓存命中仍只读
原生 hit/miss，显式缓存不计入输入 token 削减。该计划尚未实现。

## 验证

每个协议族以录制 SSE fixture 覆盖正常分块、畸形帧、断流、重试和 usage 缺失；模拟客户端用于
agent 无网络测试。`tests/stream_finalization.rs` 以本地 TCP 服务覆盖两条传输收尾边界：发完
终止帧但保持连接，以及无终止帧直接 EOF 时返回截断错误且不发布未完成工具调用。`HttpModelClient` 的单测宿主在
`service/http/tests/http_tests.rs`（经 `#[path]` 挂回 `http.rs` 的 `tests` 模块），生产文件与
测试文件分别遵守单文件行数上限。另有本地 TCP 回归覆盖“delta → role-only/ping → 错误终态”，
断言只发起一次请求且 sink 不收到重放文本。
