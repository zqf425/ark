# Code 与设置界面完整功能设计

> 状态：**已实现，真实环境验收部分完成**。Rust workspace、契约导出、web 测试、规则检查和生产构建
> 已经通过；真实浏览器下已验证线程新建/重命名/fork/归档/恢复、普通回合发送、
> 设置页 runtime tuning、provider/Skills/MCP 真实数据与空态、`subagents.auto_continue` 开关往返，
> 并修复了 SSE 空 backlog 首帧与空闲看门狗误重连两个缺陷。
> `POST /v1/threads/{id}/rewind` 的 web 入口已在 Code 会话画布实现（`RewindControl`：终态回合
> 「回退到这里」，确认后调用 rewind 并以新的 `last_seq` 重拉 detail、重建 SSE 订阅；409/404 走
> 既有错误提示通道），已由 Vitest 覆盖确认流程、错误路径、重拉重订阅与中英文 i18n 键，
> 但尚未取得真实浏览器验收证据，不计入浏览器验收清单。
> 需真实模型行为才能触发的交互（steer/中断时序、审批与输入闸门、子代理全生命周期、
> 自动续跑批次、四个右侧面板、会话级覆盖）尚未取得真实交互证据，
> 逐项清单与阻塞原因见 [发布收尾与真实环境验收](release-readiness.md) 的「验收记录 D」。
> 本需求继续作为当前 Code/设置行为契约。

## 目标与边界

交付可独立使用的 Code V1 与设置 V1：用户能管理线程、驱动和控制回合、处理真实的审批/输入闸门、
查看子代理和工作区产物，并在受控的本地授权边界内管理运行时配置、provider、MCP 与 skills。

本需求包含：

- Code：线程新建/选择/重命名/归档/删除/fork，回合发送/steer/中断/压缩，审批与用户输入，子代理
  列表及控制，Plan/Todo，Changes/File/Terminal 四个有真实数据源的右侧面板。
- 设置：通用配置、完整的 hot tuning、子代理、provider、MCP、工作区和 skills。
- 支撑上述 UI 所需的 wire DTO、端口、事件投影、持久化、HTTP/SSE 和组合根装配。
- 本需求开始前发现的正确性问题：provider 高级字段编辑丢失、SSE 控制帧序号回退、
  `ChildRunAggregates` 的 JSON 命名漂移，以及 parent steer 未进入运行中 reactor。

本需求不包含 attachment/memory、Studio、Tauri 外壳、旧 Electron 专属功能、任意 shell 交互终端、
云端后端或工作流。Terminal 面板只展示 ark 已记录的 bash 执行转录，不能把浏览器变成绕过工具沙箱的
裸 shell。

## 设计原则

1. **先修正确性，再扩展 UI**：无损配置编辑、单调 SSE 序号和真实 steer 是上线前提，不以视觉功能掩盖。
2. **服务端投影，前端只渲染**：Changes、Plan、Todo、File 和 Terminal 的领域解释在 Rust 一侧完成；
   web 只保存生成 DTO、渲染和本地交互状态。
3. **会话日志仍是真源**：目标、待办、gate 决议和工作区产物以事件追加；详情/面板读模型可由事件重建。
4. **密钥读取面最小化**：provider 列表、能力与诊断只返回 `has_api_key` 和掩码提示；设置表单点编辑时
   可经 `GET /v1/runtime/providers/{id}` 回读完整 `ProviderEntry`，包括已存 API key。该端点位于与其他
   设置 API 相同的 protected router：配置 bearer token 时必须携带 token；未配置 token 时，安全边界是
   `arkd` 仅监听 loopback 且访问本机已视为已授权。该边界不是多用户权限隔离，不能把运行时端口暴露给
   不可信本地进程或代理。MCP env/header 值仍只写不回读。空 secret 字段表示保留，显式删除需要独立
   patch 语义。
5. **真实闸门**：审批和用户输入先持久化请求事件，再由内存 broker 等待有身份的 HTTP 决议；重复决议、
   过期 id、跨线程 id 均拒绝，取消/关闭使等待者收敛而不悬挂。
6. **工作区边界不下放给浏览器**：`GET /v1/threads/{id}/files` 只投影同一会话已成功 `read` 的
   历史输出；File 面板当前使用 `GET /v1/workspace/file?path=&thread_id=` 预览该线程生效 workspace 内
   的任意文件。后端按 thread workspace containment、canonical path 与大小上限授权，浏览器不直接
   接触本地文件系统，也不能读取 workspace 之外的路径。

## 阶段 A：先行修复

### A.1 Provider 无损编辑

provider 列表读取仍为脱敏 `ProviderView`；用户点编辑后，设置页单独调用
`GET /v1/runtime/providers/{id}` 回读完整条目并回填已存 API key。headers、`max_tokens`、`temperature`
也由完整编辑条目播种。编辑读取以单调 seq 与所选 provider id 双重保护，关闭、切换、新建或删除均
使旧读取失效，迟到成功与错误都不得覆盖当前界面。`upsert` 对空 API key、headers、`max_tokens`、
`temperature` 仍保留旧值，作为非设置客户端和竞态下的无损兜底；用户可填写新值覆盖。完整读取端点受
protected router 的 bearer/loopback 本地授权边界
保护，不得用于列表、诊断、toast 或日志。MCP secret 仍不回读。删除 secret 的独立 patch 为后续能力。

### A.2 SSE 与 wire 修复

- SSE keep-alive/idle-timeout 控制帧必须复用该订阅已发送的最大 seq，不能使用旧 watermark 倒退。
- `ChildRunAggregates` 使用与全契约一致的 snake_case wire 字段并重新生成 TypeScript。
- `compaction_completed` 复用 `removed_items` 表示被折叠消息数，并提供 checkpoint 字符数；压缩后的
  checkpoint 优先保留可识别的短标识符，预算不足时明确标识裁剪，避免模型对不可恢复的早期内容作误导性回答。

### A.3 Parent steer

`TurnRegistry` 持有每个活动 parent turn 的有界 `SteerQueue`；`/steer` 仅在目标活跃且队列未满时入队。
Reactor 在安全轮次边界 drain 后写 `turn_steered` 并把文本作为用户来源历史注入。不能只追加事件而不改变
模型可见上下文。

## 阶段 B：线程、闸门与计划读模型

### B.1 线程与回合

- UI 调用既有 `PATCH`/`DELETE`，提供重命名、归档/恢复与删除确认；仅在服务端允许删除时删除本地选择。
- 实现 `POST /v1/threads/{id}/fork`，复用 `SessionStore::fork_thread`，返回新的 `ThreadSummary`；V1 以当前
  持久化 watermark 为唯一 fork 点，不复制活动 turn。历史指定 seq 需要可解释的时间线选择器，暂不暴露
  半成品 API。
- 线程列表本地搜索只针对已加载列表，归档列表显式切换，避免宣称有尚未实现的全局全文检索。
- composer 增加 steer 入口；发送、steer、interrupt 的按钮状态均由活跃 turn 和 SSE 状态决定。输入框
  context ring 弹层提供手动「压缩上下文」，调用 `POST /v1/threads/{id}/compact`。

### B.2 审批与用户输入

增加 wire 请求/响应 DTO、`GateBroker` 的交互式实现和 `/v1/approvals/{id}`、`/v1/user-inputs/{id}` handler。
决议后由 reactor 写 `approval_resolved`/`user_input_resolved`；HTTP handler 不直接伪造终态事件。一个 request
只能决议一次，父线程被取消、gate 超时或服务关闭后请求进入明确终态。
用户输入由模型通过 `request_user_input` 工具发起（参数契约 `{"prompt": string}`）：agent 在工具派发前
拦截该调用并进入 `AwaitingUserInput`，答案作为该调用的 tool result 回给模型；工具本身不可独立执行。

### B.3 Goal 与 Todo

新增带稳定 id 的 `PlanView`、`TodoEntry`、请求与快照 DTO；在 `RuntimeEvent` 补齐 `goal_updated`、
`goal_cleared`、`todos_updated`、`todos_cleared` 载荷。GET 从权威事件投影，POST 写新快照事件，DELETE 写
清除事件。Plan 面板和流式 reducer 使用同一份 DTO 与 SSE 事件，不在 TypeScript 重演领域规则。

## 阶段 C：工作区与子代理面板

### C.1 Changes、File、Terminal

- 工具事件持久化结构化参数和已截断输出；服务端从成功的 `write`/`edit` 生命周期投影 workspace change。
  Changes 面板展示相对路径、操作类型和关联 turn，浏览器不解析自由文本。
- `/v1/threads/{id}/files` 保留为同一线程已成功 `read` 的结构化历史投影；File 面板的实际预览走
  `/v1/workspace/file?path=&thread_id=`，可读取该线程生效 workspace 内的任意文件。服务端根据线程覆盖
  或进程 lease 选定 root，再做 canonical containment、symlink 与大小限制；未知 thread 不回退到别的 root。
- Terminal 是 bash tool 的只读转录投影（命令、开始/结束、退出状态、截断输出），不提供浏览器直连 shell。

### C.2 子代理

复用现有 child-runs API，在 Code 侧显示父线程 child 列表、状态、摘要、用量、子会话跳转及
abort/steer/resume。中断（failed/aborted）子代理的恢复入口是**行内消息输入框**：用户直接写要发给
它的消息，发送即 `POST /v1/child-runs/{id}/resume` 带非空 `text`；不再提供无输入的“恢复”按钮，
因为它只会让子代理把原任务重跑一遍。`child_completed` 实时事件只显示一次 toast；持久状态、摘要与跳转由右侧
`ChildRunsPanel` 重新读取 child-runs API。当前 web 不在主画布保留或恢复 50 张终态摘要卡片。

### 右栏能力目录（当前实现）

Code 右栏按宿主 `catalog.panels` 的顺序和可用能力展示。仅允许 changes、plan、subagents、file、
terminal 五个内置标识，未知项只作诊断，不执行远程内容。目录变更后选中项不可用时回落到
首个可用项。兼容原两个右侧加两个底部的旧目录和旧版无目录服务。有效空目录显示无可用面板。
插件及供应商变化后刷新能力，切回 Code 或应用重新取得焦点时重新核对。首次无供应商仍可访问设置。

## 阶段 D：设置完整闭环

1. 将 runtime tuning 定义为明确的 Rust wire view/patch，而不是 web 侧猜测 opaque JSON；所有字段沿用
   `ReloadClass::Hot` 和既有范围校验，整批非法 patch 不改变旧快照。
2. provider 表单使用阶段 A 的无损请求；测试请求可测试保存条目或未保存草稿，明文 key 永不出现在列表、
   toast、日志或测试失败消息中。
3. MCP 提供安全 edit view：返回 transport、command/url、args、allow-tools、env/header 是否已配置及
   连接状态；secret 值只接受写入，空 secret 字段保留原值。显式删除和热断开旧 session 需要独立 patch
   协议，不能由当前全量 upsert 猜测。
4. 工作区设置继续使用服务端 validate/status；skills 继续只读诊断，刷新后更新同一份 runtime snapshot。

## 验收与验证

- 每个新行为先写失败的 Rust 或 Vitest 测试，再实现最小代码；涉及 HTTP 的行为用真实 `AppState`/port fake
  覆盖，不只断言组件内部状态。
- 新增/变更 contract 后运行 `cargo test -p ark-contract --lib ts_export`，并确保
  `git diff --exit-code web/src/generated`。
- 必测故障路径：provider/MCP 更新保留 secret，gate 重复/过期/取消，steer 队满，fork 不能携带活动回合，
  文件路径越界，SSE 控制帧 seq 单调，事件重放后 Plan/Todo/Terminal/Changes 与实时结果一致。
- UI 使用真实 `arkd` 测试实例和浏览器验证：线程操作、gate、子代理控制、四个面板、热更新设置及失败提示。
- 完成前运行 `cargo fmt --all -- --check`、`cargo check --workspace`、`cargo test --workspace`、
  `cargo clippy --workspace --all-targets -- -D warnings`（环境具备时）、`npm test`、`npm run build`、
  `npm run check:rules`。

## 实现结论

本次已实现阶段 A 的四项修复、真实 parent steer 与交互 gate、线程管理及当前 watermark fork、目标/待办
事件投影、Changes/File/Terminal/子代理控制面板，以及 typed tuning、provider 与 MCP 的安全编辑闭环。

设计复核后的当前边界：File 保留历史 `read` 投影，同时由后端提供按线程 workspace containment 的
任意文件预览；浏览器仍不直接读盘。provider 列表脱敏，但设置编辑端点在本地授权边界内回读完整 API key；
MCP secret 仍只写。secret 清除不复用空字符串语义。若需要显式删除，应另行设计带字段级意图的 patch。

## 阶段 E：供应商模型目录与实际生效的模型配置

本阶段补齐 V1 的 provider 配置闭环：设置表单可在保存前或编辑已保存条目时显式查询模型目录，并在用户
选择模型后预填目录明确返回的 context window 与识图能力。查询是服务端代理的有界单次请求（10 秒、1 MiB、
500 条），错误不回显密钥或 base URL；通用目录未提供元数据时字段保持 unknown，绝不根据 model id 猜测。

选择只是修改待保存草稿，避免远端目录变化隐式修改运行配置。保存后的 context window 会约束下一父/子
回合的压缩阈值，并为用户设置的 max_tokens 预留输出空间。此前已保存但未实际使用的 headers、temperature
和 max_tokens 同步进入模型请求；核心协议头仍由 endpoint family 覆盖，防止自定义 header 破坏认证。

查询目录期间更改连接信息必须废弃旧请求的结果和导入选择。改回原地址也必须重新查询。

批量导入时，供应商除默认 `model` 外可登记最多 64 个对话模型。候选来自已查询目录和粘贴输入
（每行一个 ID），已有 ID 默认不勾选。确认后选中行并入草稿，首个对话模型成为供应商默认模型。
`models` 的类型为 `Option<Vec<ProviderModelInventoryItem>>`。部分编辑客户端省略时保留原清单，
显式传空列表时清空。Web 表单提交完整清单，线程 `runtime.model` 仍可覆盖默认模型。

### 模型能力验收（当前实现）

- 新增、编辑和批量导入时无需选择用途。手动输入 ID 后即可新增，在模型行和导入候选行均可
  独立勾选「识图」「语音」「视频」。保存后详情按 ID 合并展示，重新编辑时保留各行的勾选状态和上下文窗口。
- 勾选「语音」后模型同时支持对话和听写选择，保留原有上下文窗口与识图声明。仅转写模型在
  「高级选项」单独维护，旧配置继续可用。默认语音选择与对话选择独立，见[桌面听写](desktop-shell.md)。
- 桌面端「设置 → 通用 → 默认模型」提供「语音会话中朗读回复」，默认关闭。选择只保存在
  本机界面偏好中，作为每次语音会话的默认值。当前语音会话的「播报」可临时覆盖默认值，不回写设置。
  系统听写和模型转写均可独立开启朗读，不修改供应商、默认语音模型和对话模型。
- 编辑含语音候选的供应商时，选择自动、文件转写或两种对话音频协议。自动模式下完整端点优先，
  OpenAI Chat 兼用模型默认使用 `audio_url`，纯转写模型沿用 `/audio/transcriptions`。手动选定的
  协议适用于该供应商全部转写模型。切换选择、保存、重新打开后保持一致，不改变对话协议或默认模型。
- 「视频」只记录能力声明，勾选后不改变实际请求或附件投递。

## 阶段 F：Code 与设置的信息架构

视觉重构只发生在 `web/`：不增加 wire 字段、不改变 reactor 状态，也不让插件或 provider 实现承担界面职责。
Code 将已加载会话分为最近/归档两个本地范围，并提供大小写无关的本地标题搜索；搜索不承诺全局全文检索。
当前结构是可调宽三列：线程列表、会话画布、常驻检查器。左右侧列各自可在 200–640px 间拖动；检查器
包含 Changes、Plan、File、Terminal 四个 Tab，收起时用 `hidden` 保持挂载，不能丢失面板草稿或服务端
读模型。输入区保持现有 send/steer/interrupt 语义，运行时诊断退为低优先级状态。

设置页将既有表单按工作区、运行时、供应商、集成、Skills 分类导航。导航只控制可见内容，各 section 的 hook
和保存语义不变：provider 列表脱敏、编辑端点可回读 API key；MCP secret 仍只写不回显。模型目录仍需用户
显式选择后才进入草稿。

阶段 F 已将 Code 和设置改为面向任务执行的信息结构，并补上已加载线程的本地搜索/归档切换与设置分类导航。

会话输入框增强（验收扩展）：运行时覆盖停靠输入框（工作空间/供应商/模型/推理强度/权限）；活跃回合内
「追加」走既有 steer 路由。「排队」在目标会话详情及事件流就绪且回合空闲后按序发送。
仅收到 408/409/425/429/5xx 响应时以 500ms 起指数退避自动重试，最多 8 次。传输结果未知时
保留队首并等待用户确认，切换会话不重新触发发送。每条队列消息首发和重试共用一个 `request_id`。
附件走 `/v1/attachments` 上传。关联期间若发生会话或回合切换，保留原草稿及附件引用，禁止自动改投。
技能指定为 `/id` 显式提及（复用激活
语义，不新增 wire 字段）。推理强度按 [ark-llm](../modules/ark-llm.md) 的协议映射生效，线程存储与恢复
包含 `runtime.reasoning_effort`。
在后续界面复核中，Code 已收敛为会话优先的 ARK Console 三列工作台；右侧检查器可收起但保持挂载，
两侧宽度可调。这是一层渲染和本地布局状态的变更，未修改 `ark-agent`、HTTP/SSE 契约、插件总线或
运行时语义。

## 阶段 G：界面国际化与可读性偏好

> 状态：**当前实现**。

web 在 `shared/i18n/` 提供唯一的消息资源和 `I18nProvider`。当前支持简体中文与英文，默认简体中文；
设置的“外观与语言”区域允许用户切换显示语言、小/中/大字号及浅色/深色/跟随系统主题（默认跟随系统）；跟随系统时监听系统配色变化并立即应用，改动只持久化到本机浏览器
localStorage。该偏好是纯渲染状态，不能写入 runtime 配置、更不能为它增加 Rust DTO 或 HTTP 接口。

设置导航和新增加的外观区域已使用消息键。后续所有用户可见 UI 文案必须接入该资源，新增功能须同时提供
中英文案和相应测试；不得继续增加硬编码用户文案。现有功能将在后续界面迭代中逐步迁移，以避免把无关
UI 重构混入本需求。

## 阶段 H：压缩阈值归属模型上下文窗口

> 状态：**当前实现**。

运行时调优不再提供「上下文压缩阈值」配置项（`tuning.context_limit_tokens` 从 `TuningSettings` /
`TuningConfig` 移除，配置文件中的历史取值按未知键忽略并记录诊断）。压缩阈值改为从模型上下文窗口
推导：有效 provider 声明的窗口 × 80%（`ark_llm::COMPACTION_TRIGGER_RATIO`，与渲染层上下文环的
警示水位一致）并预留条目 `max_tokens`；窗口未声明时按默认窗口 `ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`
（256K，与设置页模型清单未声明窗口的兜底一致）推导，压缩不被禁用。

阈值经 `GET /v1/runtime/providers` 的 `compaction_threshold_tokens` 发布（仅当完全无有效 provider 时
字段缺省）。会话上下文环以所选模型真实 `context_window_tokens` 为分母，以压缩 threshold 为环内刻度/
警示线；字段缺省时隐藏对应刻度。footer 曾展示的水位已移除，上下文占用只在上下文环常驻展示。设置页移除该
输入项，模型清单行的「上下文窗口」成为压缩行为的唯一入口；界面文案明确「模型窗口的 80%」语义。

上下文占用取最近一次有效正 `prompt_tokens` 读数。provider 未返回用量而产生的全零样本仍算一次模型
调用，但不得把已有读数覆盖为 0；HTTP 用量快照通过 `last_valid_prompt_tokens` 恢复该读数，live 事件
同样保留它。从未取得有效读数时显示“未知”，不得伪装成 0 token 或“窗口不可用”。

### 线程统计的快照与增量（当前实现）

详情和统计栏补读共用同一条用量合并路径。详情水位为 10、HTTP 聚合已含第 11 条事件时，
无论第 11 条用量先由 HTTP 还是 SSE 到达，示例中的 1 次调用、110 token 和 25 ms 模型耗时
都只能计入一次。第 12 条新样本应正常累加。用量覆盖范围内的正文、审批仍需处理。
早于请求水位的响应只释放自己的请求，切换线程、回退或重载前的请求不得污染新的统计。
旧服务省略水位时保留按样本数合并的兼容路径。

## 阶段 I：新增供应商不隐式切换全局默认

> 状态：**当前实现**。

设置页供应商表单的保存（新增或编辑）只登记条目：请求恒以 `make_default: false` 提交，表单不再提供
「保存后设为默认」勾选（只新增供应商，不改写默认；默认值只在
专门入口手动修改）。此前新增供应商时该勾选默认勾上，保存即把 `default_provider_id` 指向新条目——所有
未显式设置会话覆盖的线程都跟随默认通道解析模型，表现为"新增供应商后正在执行的会话模型被静默切走"。

默认供应商的切换保持显式动作：列表行的「设为默认」按钮（`POST /v1/runtime/providers/{id}/default`）与
「设置 → 通用」的默认模型选择器；后端 `upsert(make_default)` 契约不变，MCP 等其他客户端不受影响。
回归测试 `ProvidersSection.test.tsx` 钉住三条：新增保存携带 `make_default: false`、表单无该勾选、
行内「设为默认」仍到达 default 端点。

## 阶段 J：新任务页复用会话输入框

> 状态：**当前实现**。

ARK Console 的 `new` 场景（⌘K「新建任务」）此前是独立的简化 textarea + 静态工作区/权限 chip：
工作空间无法切换、模型无法选择、附件不能添加，与工作台会话输入框形成两套能力。本阶段把该页的
输入区替换为会话输入框本体（`Composer`，`threadId = null` + `onPendingStart` + 暂存覆盖
`stagedRuntime` / `onStagedChange`），不加 wire 字段、不改运行时语义：

- 会话存在前即可用：工作空间 pill（active/recent + 新增项目空间）、供应商/模型二级 pill、
  权限档位 pill、推理强度、附件（+ 菜单 / 粘贴 / 拖拽）与 `/id` 技能提及。pill 的选择写入页面
  暂存覆盖，不产生线程请求；附件仍走 `/v1/attachments` 上传。
- 发送是一次完整投递：`POST /v1/threads`（staged workspace 经服务端 `WorkspaceService::validate`
  种为覆盖）→ `PATCH /v1/threads/{id}`（provider/model/autonomy/reasoning_effort）→ 逐个
  `POST /v1/threads/{id}/attachments` 关联 → `POST /v1/threads/{id}/turns`（首回合）。
  成功才清本次草稿、选中线程并跳转。创建成功后保留线程，准备失败不启动回合。
  派发失败保留草稿和会话，读取详情及活动回合，Goal 另查计划。网络中断、409、服务错误均不得
  自动删除、另建或重发。用户可查看原会话，普通首轮只有核对为空且用户明确确认后，才能向
  同一线程重试相同内容和附件，复用原 `request_id`。Goal 无回执，不自动重试。
  回执有界且不跨服务重启。同一标签页刷新后保留原草稿和待核对目标，不恢复任何可执行请求。
  用户解除关联后才能主动新建。浏览器禁用标签页存储时仅当前页面能保留核对目标。
  页面不设模式卡片：新会话一律直接启动首回合，变更审查保留在 ⌘K 命令面板入口。
- 该路径不受 SSE `streamStatus` 闸门约束（尚无流可订阅），仅 `sending` 阻塞
  （`canSendToThread` 的 `pendingStart` 语义，单测钉住）。草稿存于 store 保留键
  `NEW_TASK_DRAFT_KEY`（`'new-task'`，与线程 UUID 命名空间隔离），随既有 localStorage 镜像持久化。
- 回归测试 `NewTaskPage.test.tsx` 钉住：无会话时输入框/附件菜单可用、投递序列
  （create→PATCH→associate→start）与成功清空、失败保草稿、附件先关联后随首回合提交。
- 界面收敛（阶段 J 后续）：页面移除 Code/Plan/Review 三张模式卡片——Plan 语义随卡删除（发送即建
  会话并启动首回合），Review 不经新任务页进入（⌘K 命令面板的「审查工作区变更」仍是入口）；
  删除 `console.new.mode*` 6 个失效 i18n 键，页脚提示改为 `console.new.recentHint`。
  回归测试钉住页面不渲染 `.console-new__modes`。
