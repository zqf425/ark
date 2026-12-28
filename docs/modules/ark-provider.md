# ark-provider 模块设计

## 职责与边界

`ark-provider` 管理模型 provider 的配置文档、校验、脱敏视图、默认条目管理、热更新映射、连通性探测和
显式触发的模型目录查询。它依赖 `ark-llm` 把有效条目转为模型客户端，但不实现流协议解析。

API key 在 upsert 路径是写入输入，读取分两个出口：列表/能力/诊断一律走 `ProviderView`，只给
`has_api_key` 与掩码提示；`GET /v1/runtime/providers/{id}` 是编辑专用读取，返回完整
`ProviderEntry`（含已存 API key），仅设置表单使用，使编辑已保存条目时密钥字段不为空。该完整读取端点
位于 `ark-server` 的 protected router：配置 bearer token 时必须认证；未配置 token 时，授权边界是
`arkd` 只监听 loopback，访问本机即视为已授权。这不是多用户密钥隔离，运行时端口不得暴露给不可信本地
进程或代理；provider crate 只提供数据能力，不自行实现第二套鉴权。

生产组合根以 `<root>/config` 构造 store，实际文档为 `<root>/config/providers.json`；provider crate 只使用
调用方传入的目录，不自行推导全局根。持久化与内存快照更新由同一个 store 串行完成，确保下一次 resolve
立即读取一致配置。`resolve` 与 `resolve_for_model` 在同一个 document guard 内完成条目选择、默认模型 pin、
served-model 校验、context window 查找与 config 组装；纯选择 helper 是 `domain::validate::resolve_from_document`。
不得先释放锁再重新读取目标条目，否则并发换表可能把旧凭据与新模型的窗口/能力拼成一份配置。

听写与对话共用供应商的地址和密钥。听写候选 `speech_models` 去除首尾空白、去重后上限为 64。
编辑时省略该字段保留原清单，显式 `[]` 清空。同一 ID 可同时登记在 `speech_models` 和对话模型
`model` 或 `models` 中，对话解析、识图和上下文查询继续使用该模型的元数据。
仅在 `speech_models` 中登记的 ID 只用于转写，即使对话清单为空也不能作为未知对话模型放行。
仅含转写模型的供应商允许 `model` 为空且不填密钥，可在设置中编辑，不能设为默认对话供应商。

可选的 `video_models` 只保存当前 `model` 或 `models` 中声明支持视频的 ID。部分更新省略该字段时，
仅保留合并后仍登记的对话模型，显式 `[]` 清空。该声明用于配置和展示，不改变附件投递或模型请求。
更换首个对话模型时，省略的窗口和识图声明只从相同 ID 的旧记录回填。移除固定的默认对话模型
时一并清除该选择，重新添加同名模型也不会恢复旧选择。

`providers.json` 顶层可选 `default_speech_model` 只存 `provider_id` 与 `model`，
列表和变更响应返回同名的脱敏引用。`set_default_speech_model` 仅接受已启用供应商的
已登记语音模型。传入 `None` 只清除默认选择，保留供应商和模型。删除、禁用供应商或移除所选语音模型时，
同一次原子写清除失效选择。桌面宿主的 `speech_provider()` 同次解析当前供应商的地址、模型、转写协议和凭据，
未选择则返回 `None`。带语音模型的地址只允许 HTTPS 或明确以 `127.0.0.1`、`localhost`、
`[::1]` 为主机的 HTTP，拒绝用户信息、查询参数和片段。服务端不发起听写请求。

转写协议属于供应商编辑项。省略 `speech_protocol` 保留原值，旧配置或显式 `auto` 根据当前选中的
语音模型解析。直接读取旧配置时，端点格式沿用对话服务的缺省值和别名解析规则。
完整转写路径使用 `audio_transcriptions`，完整 Chat 路径或 OpenAI Chat 下同时
登记为对话与语音的模型使用 `chat_audio_url`，其他使用原转写协议。支持明确选择
`chat_input_audio`。与明确路径冲突的配置在使用前报错。禁止从供应商名称推断协议或失败后重传录音。
配置中的 `api-key` 或 `x-api-key` 按不区分大小写选取，仅向桌面输出一个明确的认证头，
冲突拒绝。未指定时由桌面使用原 Bearer 认证。其他自定义头不进入语音请求。

加载 0.4.6 的 `speech_provider` 时，优先在地址和密钥相同、已启用且未登记同名对话模型的供应商中
追加语音模型，根地址和同源的 `/v1` 视为相同。若无法共用，创建独立语音供应商，保留原对话配置。
迁移原子写入新清单和默认引用并移除旧对象，密钥仍按现有机制明文保存在供应商条目中。
若写入失败，本次启动保留内存中的迁移结果，下次写入或启动重试。损坏的文档和不安全的旧地址
不会自动改写。语音读写在共享锁内核对磁盘文档与内存快照，防止覆盖已损坏或被外部改动的文件。

默认条目是管理面的一部分：`upsert(entry, make_default)` 可在写入时设默认（禁用条目不可设默认）、
`set_default` 要求目标存在且启用、删除默认条目即清空默认；`default_provider_id` 持久化在
`providers.json`。list 视图同时返回 `active_provider_id`（当前可实际服务的默认条目）与有效的
`default_model` pin。`GET /v1/runtime/providers` 与 upsert/delete/set_default 的变更响应必须走同一份
列表投影：变更响应若丢掉 `default_model`，设置页会把刚钉住的模型显示回供应商条目自己的 `model`。
无显式 provider id 的回合经 `resolve(None)` 使用该默认；`resolve_vision(id)` 与 `resolve` 同一选择规则，
只返回显式正向声明的 `supports_vision`（`None` 一律按未声明处理）。

编辑现有 provider 时空 API key、headers、`max_tokens`、`temperature` 均表示未修改并保留存储值；这使
普通表单保存不会破坏高级配置。显式清空需独立 patch 语义，不得复用空值。`models`
刻意不在此列：设置表单持有完整清单（由脱敏视图播种），一次保存表达完整新列表，空列表即清空。
表单会回填已存 api key 后原样提交，因此该保留语义仍是幂等的兜底而非编辑主路径。

每个 provider 除默认 `model` 外还维护一个模型清单 `models`（`ProviderEntry.MODELS_MAX = 64`）：保存时
归一化（trim、去重、去掉与默认 `model` 相同的项），超上限整体事务性拒绝而非静默截断。清单只做
"该供应商可用的模型"登记，回合仍以 `model` 为默认——线程运行时覆盖 `runtime.model` 时由
`resolve_thread_provider` 用覆盖值替换默认模型，因此清单是新模型进入会话选择器的登记表，不是
每回合的解析来源。`ProviderView.models` 是该清单的脱敏镜像。清单登记不依赖目录导入：设置页提供
手动「新增模型」入口（`appendManualModel`），无 `/models` 路由的供应商也能登记模型；手动行不带
任何元数据假设（窗口/识图保持 unknown），不套用目录导入的 256K 兜底。

`ProviderStore::new` 构造离线表，允许本地保存、查询与解析。需要联网时由组合根经
`with_catalog_client` 注入受管客户端。连通性探测通过 `ModelCatalogClient::probe_client` 复用目录
连接池的代理、TLS 和重定向策略，仍使用单次请求和独立探测时限。未注入传输时目录查询返回
`RuntimeUnavailable`，探测返回 `ok=false`、无 HTTP 状态的脱敏诊断，不向上游发起请求。

模型目录只在用户点击导入时请求，既可引用已保存条目，也可使用未保存草稿；空草稿密钥/header 会复用
同 id 的已存机密。目录解析出的 `context_window_tokens` 和 `supports_vision` 只有用户选择模型并保存后才
持久化；`max_output_tokens` 仅出现在目录响应中供设置 UI 展示，不进持久化条目。缺失元数据必须保持
unknown，禁止按模型名推断。已禁用条目仍可查询目录，便于在启用前完成配置。目录响应由 `ark-llm`
限时、限体积、排序和去重，provider 层不缓存明文密钥或远端响应。目录 URL 的版本段由 `ark-llm` 与聊天
请求共用同一规则，provider 层不得自行拼接 `/v1/models`。

清单条目是 `ProviderModelInventoryItem`：除 id 外还可携带该模型各自的 `context_window_tokens` 与
`supports_vision`（None 即 unknown，禁止按名称推断）。反序列化兼容旧的纯字符串数组，旧数据读为
unknown 元数据。线程覆盖模型时经 `resolve_for_model` / `resolve_vision(id, model)` 套用清单里该模型的
元数据：覆盖值等于默认 `model` 时读条目级字段，命中清单项时读该行，覆盖到无清单记录的模型时上下文窗口
置空、识图记为 unknown——绝不把默认模型的窗口或识图标记套到别的模型 id 上。默认 `model` 的元数据存放在
条目级字段（清单归一化会去掉与 `model` 相同的项），不依赖清单。设置页把默认模型与清单模型渲染成完全相同的
行、每行只编辑自己的元数据，正是这一「每行归属」语义在 UI 上的对应；`headers` / `temperature` /
`max_tokens` 是供应商级字段，对所有模型生效，不属于任何一行。

`served-model` 校验：条目带**非空清单**时，`resolve_for_model` 拒绝既不等于条目默认 `model`、也不在
清单里的覆盖模型（默认供应商 pin 了 `default_model` 时，条目默认 `model` 仍可服务——pin 只改默认请求发什么，
不改条目能服务什么；清单在归一化时会剥掉与 `model` 相同的项，所以它不在清单里），错误文本列出全部可服务模型（默认 + 清单，默认模型只列一次），使「model 与 provider_id 配错对」
在派发前失败并可被模型自我纠正，而不是在 provider 网关上 404。条目**无清单或空清单**（从未导入目录；设置页保存手填供应商时总是写 `models: []`）时
仅排除已知的纯转写模型，其他覆盖保持放行。store 无法区分「目录不可知」与「模型不存在」，强校验会破坏从未导入目录的合法覆盖。
要获得校验，先在设置页导入该供应商的目录。该 served-model 校验只作用于 `resolve_for_model`；
`resolve_vision` 对未知覆盖模型仍返回 unknown（识图不放行），不做同款校验。`resolve_for_model` 的签名是
`Result<ProviderConfig>`：`provider_id` 未给且无默认供应商时返回 NotFound（子代理以此回落父模型），
其余失败（具名 provider 不存在/无 key/模型不在清单）都是带诊断的 validation 错误。

`headers`、`temperature`、`max_tokens` 不是仅供展示的字段：有效条目必须将它们映射到每个实际模型请求。
保存条目时，若默认模型或清单模型已声明上下文窗口，则拒绝 `max_tokens >= context_window_tokens`，
避免输出预留吃掉全部输入空间；未知窗口仍允许保存，由运行时使用显式兜底。目录已知的上下文窗口在回合内按 80% 比例推导压缩阈值，先预留模型输出空间；算术唯一实现为
`ark_common::compaction_threshold`（`ark_llm::COMPACTION_TRIGGER_RATIO` 仅保留为公开比例常量）。
未声明窗口的条目按默认窗口 `ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`（256K，与设置页模型清单的
兜底一致）推导，压缩不被禁用。该阈值同时随 `GET /v1/runtime/providers` 的
`compaction_threshold_tokens` 发布给渲染层（仅当完全无有效 provider 时字段缺省，界面隐藏水位）；
`list()` 的窗口/阈值选取镜像 `resolve()`：默认供应商 pin 了 `default_model` 时读该模型清单行的
窗口，否则读条目级字段——列表视图与第一回合必须除以同一个数。会话上下文环按**生效模型**取数：
`ProviderStore::context_window_for(provider_id, model)`（端口方法
`ProviderService::context_window_for`，HTTP 形态 `GET /v1/runtime/providers/context-window`，
查询键 `provider_id`/`model` 均可省略）按 `resolve_for_model` 的同一规则解析——覆盖模型命中清单行
读该行，等于存储 `model` 读条目级字段，其余按 256K 兜底，从不返回 `None` 分母；provider 完全不可用
时 404，界面隐藏水位。渲染层禁止本地复刻该选取（Rust/TS 双实现红线）。
运行时调优不再提供全局压缩阈值配置：上下文大小一律归属模型条目。

## 待审计划：缓存能力解析

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划为 provider 默认模型与清单模型增加
可选 prompt-cache capability，线程选定 model 后按“模型覆盖 → provider 默认 → automatic”解析，并与
endpoint format 校验后写入 `ProviderConfig`。未知能力不发送显式 cache 字段，不按 provider 名称推断。
该计划尚未实现。

## 验证

覆盖 URL、模型 ID、温度、重复 ID、密钥掩码、探测超时、目录错误/大小边界、目录鉴权头、disabled 条目
发现以及失败后旧快照不变。`ProviderStore` 的单测宿主在 `service/store/tests/store_tests.rs`
（经 `#[path]` 挂回 `store.rs` 的 `tests` 模块），`service/store/tests/speech.rs` 覆盖语音清单上限、默认选择、
编程模型隔离和 0.4.6 迁移。

## 当前实现 · 回合输入边界

父回合通过 ProviderStore::resolve_turn 一次锁定同一份表，按显式覆盖、默认固定、登记模型的顺序选取模型，返回连接、窗口和识图声明。替换配置只影响下次解析。endpoint_available 仅检查可用性。
