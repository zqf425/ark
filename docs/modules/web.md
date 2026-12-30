# web 渲染层设计

## 职责与边界

`web/` 是 React + TypeScript Code 模式渲染层。它使用 `ark-contract` 生成类型和 typed client 渲染线程、
回合、工具、审批与设置；业务语义、路径归一化、脱敏、截断和事件到 item 的映射不应在前端重复实现。

## 约束

- **当前实现**。工作区读取由 `features/workspace` 统一提供，同代 view 与 diff 才能成对发布。
  会话列表和输入框订阅全局根，线程覆盖仍独立。设置页与会话共享供应商、定时任务和计划的公开入口。
  导航、侧栏与面板选择归壳层管理，外部只读取会话导出的窄选择器并调用明确命令。跨功能的
  生产代码导入由 TypeScript AST 检查，类型依赖与值依赖分别统计，禁止跨域穿透和功能域循环。
  `features/providers`、`features/schedules`、`features/plans` 和 `features/runtime` 各自负责接口及共享逻辑，
  供应商只共享脱敏列表，合并在途查询，写入成功以返回目录替换并使旧读取失效。表单编辑草稿仍归原页面。
  生产代码跨域仅从 `features/<域>/index.ts` 引用，`shared` 不得反向依赖功能域。
  `check:rules` 复用 TypeScript 编译器检查 import、re-export、动态 import 和类型引用。
  `features/shell` 承载独立的场景和布局状态，`code-session` 仍持有单个会话 store 与单一订阅。
  右栏读取宿主能力目录的有序项，仅按内置 ID 匹配本地组件和文案。未知项仅诊断，
  重复或缺少所需能力的项不加载。旧版底部布局补回子代理入口，旧服务缺少目录或端点时沿用五项。
  切回 Code、窗口聚焦、插件或供应商变化后重新查询，过时响应不得覆盖较新的目录。
  暂时断网或服务错误保留最近一次有效目录和面板草稿，明确拒绝访问或有效空目录仍撤下面板。

- 规模检查与 Rust 共用 [分级规则](../requirements/ai-friendly-engineering-foundation.md)。
  TSX 文件和组件函数分别评估，组件内事件处理仍按业务函数评估。生成目录只豁免规模，
  `check:rules` 仍验证其生成头并禁止手写重复契约。

- 不手写 Rust 已拥有的 DTO、错误码 union 或类型别名；未建模的请求组合和纯 UI 状态仅放在
  `src/shared/contracts/web-only.ts`。
- 运行时请求集中在 feature API/client 层；组件不直接裸 `fetch('/v1/...')`。
- 已生成的 RuntimeEvent 由事件归并器逐项归类，新增类型漏处理时无法通过编译。
  更高版本服务的未知帧仍只推进游标。权限入口共用由 Autonomy 约束的文案键和选项顺序。
- SSE 消费保存最后 `seq`，断线后使用 `since_seq` 恢复；页面必须能处理压缩产生的显式空洞。
  会话列表对 `thread_updated`（手动改名与首轮启动时的自动命名共用同一事件）做行内折叠
  （`threads-slice.renameThreadRow`）：只改该行标题、保持行序，列表接口在下次刷新时仍是权威。
  每条成功建立的连接（含重连）都要重新上报 `open`，因为 composer 以 `streamStatus === 'open'`
  为发送闸门，重连后停留在 `reconnecting` 会让线程在刷新页面前无法再发消息。指数退避只在连接
  稳定存活一段时间后重置，不能每收到一帧就清零，否则运行时重启时会形成重连风暴。
  `onError` 写入的传输诊断不能被随后裸 `onStatus('reconnecting')` 抹掉：仅显式传参或恢复到
  `open` 才清除 `streamError`。
- 实时回合的工具行由前端 reducer 折叠:`tool_call_started`/`tool_call_finished` 在 wire 上是
  裸事件(服务端只把它们折叠进**持久** items 投影,实时通道不发 item 快照),渲染器直接使用
  Rust 事件携带的 `item_id` 映射工具行,否则回合进行中的画布缺所有工具行——工具卡、
  正文路径白名单(prose-path-links)全部落空,直到整页 detail 重载才补齐。父画布与子代理
  transcript 共用 `state/item-projection.ts` 的字段投影,不得在前端复制稳定 ID 算法。
- reducer 的 token 热路径用有界原型层写时复制记录（`items-draft.ts`，64 层后物化），
  `itemsById` 与 `turnLastEventAt` 不随每个 delta 复制全历史；`groupByTurn` 在 `itemOrder`
  引用未变且缓存对应本次事件的起始消息表时才增量更新。React 合并多次更新时按最新消息表重建分组。
  当活跃回合已有的回答或推理行连续更新时，`createTurnLayoutSelector` 保持外层分组和导航引用稳定，
  仅活跃的 `SessionTurn` 订阅正文。历史回合不各自监听 store。用户行、回合状态或顺序变化、
  事件基线不连续时重新投影，保证回合结束后正文完整。流式输出期间统一禁用回退，避免逐帧扫描消息。
  跳转预览按回合分组对象缓存。usage 在途尾部同样只在结算时物化。
  合成预算同理：消息卡片（`.ark-msg--assistant` / `.ark-reply`）不叠 `backdrop-filter`，改用接近不透明的
  面板底色。常驻屏幕上、不依赖用户动作的无限 CSS 动画一律禁止：运行中会话行的 mark 只用强调色
  边框/底色加静态 `conic-gradient` 环（`::after`）表达运行态，状态栏在线圆点（`.console-dot--live`）
  只用强调色填充加静态 3px 环——它们的 `box-shadow` 脉冲、`opacity` 闪烁与旋转环实测占了空闲态
  绝大部分 CPU，且不得用 `@property` 角度动画每帧重绘渐变。真正随用户动作出现或消失的动效
  （回合运行中的能量线扫光等）不受此限。
  reasoning delta 是回合事件的主体（长回合可达数万条），因此流式热路径不得在 JavaScript 中按 delta 逐字符扫描全文。
  `ReasoningBlock` 流式期间只从尾部倒序取末尾 3 行，整段行数只在结算时统计一次；`LiveActivity`
  的最新流式行同样从 `itemOrder` 尾部倒序扫描，`reasoningTrail` 用原生 `trim()` 去除首尾空白后
  以 `slice()` 保留尾部，连续空白不再逐字符调用正则。
- **当前实现**：计划面板显示线程目标、执行状态、剩余预算和暂停原因。保存普通目标继续走
  `POST /v1/threads/{id}/goal`，仅显式启动、暂停、恢复或编辑持续目标时调用
  `POST /v1/threads/{id}/goal/control`。启动和恢复由服务端开回合，前端不再重复投递。
  清除沿用 `DELETE /v1/threads/{id}/goal`。`goal_run_updated` 更新 plan 并触发面板按需刷新，
  `goal_updated` 和 `goal_cleared` 移除旧运行状态。完成标签仅表示模型报告完成。
  输入框加号菜单可在原草稿前插入 `/goal`。开头独立的 `/goal` 优先于技能选择、排队、steer 和普通消息。
  `/goal` 打开计划，`/goal <目标>` 启动，`pause`、`resume`、`edit <新目标>`、`clear`
  为子命令。新任务页只接受启动，先创建线程并写入用户选择的运行配置。控制请求不接收附件，
  带附件的命令提示用户并保留草稿。
- Plan、Changes、File、Terminal 面板订阅 `workbenchRevision` 而非 `lastSeq`。右栏收起或 tab
  未激活时这些面板不发请求，重新可见后再拉。流式 Markdown 在 `streaming` 期间跳过 highlight.js，
  回合块使用 `content-visibility: auto`。本地队列条目按线程和 UUID 保留发送状态、重试时间及次数，
  首发及重试复用该 UUID 作为 `request_id`。收到 408/409/425/429/5xx 时从 0.5s 起指数退避，
  最多自动重试 8 次。无响应的传输异常显示送达未知，暂停直到用户明确重试或移除。
  切换会话不清空暂停和退避状态。发送时选中线程、详情所属线程和目标线程必须一致，详情和 SSE 均须就绪。等待加载或重连时仍可编辑草稿，暂停发送和追加。
  发送闸门与命令错误只存在 `sendingByThread`/`commandErrorByThread`；回退、编辑重发和运行时控件的失败也写入当前线程（无线程时用 `NEW_TASK_DRAFT_KEY`）的错误横幅。
  Composer 以 `activeTurnId` 判断回合是否仍在运行，中断请求在途时不得把界面打回普通发送，也不得提前冲刷排队消息。
  附件关联与新任务创建期间同样占用 `sendingByThread`，上传未完成时禁止发送。已上传的附件引用在内存中按
  线程保留。关联后复核提交时的线程、详情实例与回合，目标改变时保留草稿和附件并提示重新确认。
  成功发送只清除本次提交的附件和技能。
- 供应商目录导入的每次查询具有独立标识，修改供应商 ID、地址、密钥、端点格式或请求头时失效，
  包括改回原值的情形。仅匹配当前请求的响应能展示，确认导入时再次校验。
  `SessionStatsBar` 的时钟只订阅运行标记与总时长。`createSessionClockSelector` 按组件实例缓存已结算时长，
  仅在 `activeTurnId` 或 `roundIndex` 引用变化（含回合结束、用量播种与重置）时重算。流式增量只更新
  运行回合的计时行和事件锚点，保持索引引用；统计条按秒通过 `roundIndex` 直接取该行与同一快照的锚点，
  门禁变化时立即重新采样。增量本身不会触发统计条重绘或遍历历史回合。
  `lastSeq` 每个事件
  （含每个 text delta token）都递增，作为 effect 依赖会让每个 token 触发约 6 次 HTTP 全量重取；
  只有 `goal/todos` 与 `tool_call_started/finished` 这些会改变服务端投影的事件才递增 revision，
  detail 播种、重置与 `thread_rewound` 另做单调推进。
  Changes 面板的**工作区 Git 投影**（`GET /v1/workspace` + `GET /v1/workspace/diff`，整仓读取）不随
  每个 revision 立即重取，而是落在 400ms 尾随窗口里合并：一次工具调用突发只付一次全量 diff 读取，
  窗口结束时仍会重取故不会丢更新；线程切换、手动「刷新差异」与切换工作区立即重取。面板的
  线程级 `GET /v1/threads/{id}/changes` 仍按 revision 立即重取（它就是逐次工具调用变化的投影）。
  工作区读取在同一批共享请求，显式刷新和切换成功会撤销旧读取，旧响应即使 transport 忽略 abort
  也不得覆盖新响应。view 与 diff 的 generation 不一致时重读一次，仍不一致则提示刷新。
- SSE 空闲看门狗以“是否收到字节”为存活依据，不以“是否解析出事件帧”为依据：`stream()` 在每次
  `reader.read()` 拿到非空字节时上报活动，订阅层据此重置 75s 看门狗。只到达 `: keep-alive` 注释帧的
  空闲线程因此保持同一条连接；只有真正无字节静默超过阈值才 abort 并从最后 `seq` 重连。注释帧不进入
  reducer，也不改变 `lastSeq`。
- 回合进行中叠加一条“数据帧看门狗”（45s）：字节看门狗只看传输字节，无法发现“订阅者已被 store 按慢客户端丢弃、连接只剩 keep-alive 注释”的僵尸形态——心跳不断喂狗，前端却再也收不到任何事件，正在运行的回合就此在画布上冻结。因此线程处于活跃回合（`turn_started`/`turn_steered` 置位，终态事件清除）时，只有**解析出的数据帧**才重置该看门狗；超时即主动断开并从最后 `seq` 重连，由 replay 补齐缺口。纯空闲线程（无活跃回合）只有心跳，不启用该看门狗，保持原字节判活行为。订阅建立时若 detail 快照已带活跃回合（中途打开运行中的会话），`turnActive` 初值由 `runtime_snapshot.active_turn` 提供，并在连接打开时就武装该看门狗——该回合的 `turn_started` 在 `since_seq` 之下，永远不会在这条连接上到达。
- 页面按父线程 ID 和稳定 `notification_id` 保留最近 200 条已显示的 `child_completed` 提示标识。
  切换线程或组件重挂后，同一通知以新 `seq` 补投时不重复弹出 toast，恢复执行后的新通知仍会提示。
  去重只作用于 toast，每个新序号仍推进 `childRunRevision`。reducer 不在主画布 item 投影保留完成摘要副本。
  持久查看统一由右侧 `ChildRunsPanel` 通过 child-runs API 重新读取。wire 中有界的
  `ThreadDetail.child_completions` 仍可供其他客户端使用，但当前 web 不将其恢复成主画布卡片。
- 子代理监督只由 `child_activity` 与 `child_completed` 驱动刷新，不能因文本 token delta 重复请求
  child-runs；排队与运行同样必须显示为用户文案。已决审批在当前页面会话中保留为历史卡片。用户输入
  gate 分两种形态：待回答的 pending 卡来自 `userInputs` 门控通道，钉在流末尾（这是活着的“请回答”入口）；
  已回答的问答是会话历史，渲染为提问回合内的一行折叠摘要（`AnsweredGateRow`，`ark-answeredgate`），
  锚点是 store 投影里的持久 `user_input` item（`user_input_resolved` 使用事件携带的
  `item_id`，`status: completed`，`text` 为提问、`detail` 为回答），
  因此回合结束后流末尾不再堆叠已回答卡，切换会话或刷新后（detail 重建投影）问答记录仍在原回合可见。
  流末尾只渲染 pending 的用户输入卡（`userInputCards` + pending 过滤）。刷新后的待处理 gate 只可来自
  服务端的 runtime 快照，web 不得从历史 item 猜测仍可提交的 gate id。
- detail 返回 `runtime` 时，web 在以 detail watermark 建立 SSE 前将 active turn 和其中的待处理 gate seed
  到本地状态；SSE terminal/resolved 事件仍是后续状态的权威更新。
- Code 右侧的 Plan、Changes、File、Terminal 均调用服务端 API。`GET /v1/threads/{id}/files` 仍是
  “本线程曾成功 `read` 的内容”历史投影；当前 File 面板使用
  `GET /v1/workspace/file?path=&thread_id=` 预览该线程生效 workspace 内的任意文件。后一个端点由后端
  按 thread workspace 覆盖优先、进程 lease 回落的顺序做真实路径 containment 与大小限制；浏览器不
  直接接触本地文件系统。子代理控制请求始终带父线程 query，不能只凭 child id 操作。
- Changes 同时展示活动工作区的服务端受限 Git 投影（暂存、未暂存、未跟踪）；切换请求仅提交路径给
  `arkd`，运行中存在父回合或子代理时服务端拒绝切换。浏览器不读取目录、Git 或未跟踪文件内容。
  差异文件行默认折叠，展开后渲染服务端 `patch` 字段的行级 diff（解析仅在展开时进行，面板打开
  不全量解析所有 patch）；`patch` 缺失（二进制或超出字节上限）时明确提示，浏览器不自行 diff。
- 会话标题下方的 `SessionStatsBar` 展示线程级用量；会话流不再有统计 footer。统计条由
  `GET /v1/threads/{id}/usage` 的整线程聚合播种，并折叠后续 live `usage` 事件，展示调用数、活跃
  总时长、tokens、缓存命中率、费用、最近速度、压缩摘要与错误。前端 fold 与 Rust `Usage::merge`
  同构：`cache_hit_rate_approximate` 随样本粘性传播到聚合（任一近似样本即总率近似），缺失计数
  仍使聚合率未知。播种由线程 detail 加载链发起，
  请求开始时记录会话与已采纳用量水位的较大值。响应的 `last_seq` 只推进
  `usageSeedSeq`，会话 `lastSeq` 仍由详情和 SSE 驱动，避免跳过正文、审批或重连回放。
  详情加载和统计栏补读按请求归属、代次、线程、水位与样本数校验，在一次 store 更新中写入
  用量、分回合耗时、上下文和索引，显式报告是否采纳。过期响应只能释放自己的请求和在途尾部。
  按序重放响应水位之后的用量和对应模型耗时，旧服务端缺少水位时按样本数跳过已覆盖前缀。
  已覆盖的后到用量只收尾流窗口和更新事件游标，不再累加用量或耗时。上下文按独立序号只前进。
  在途样本以
  不可变链表 O(1) 保留，结算时才按事件 `seq` 排序；HTTP 在途期间允许补收
  尚未见过且低于 `lastSeq` 的 usage 帧，重复 `seq` 不重复折叠。统计条仅在
  store 尚未播种时补取，已有聚合不因 `samples` 变化重放日志，调用数直接读 live 聚合。它不读取
  有界诊断分页 `GET /v1/debug/llm-rounds`，因此调用数和耗时不会因分页截断变成下限。上下文占用只在
  输入框工具条的 context ring 常驻展示：分母取所选模型真实 `context_window_tokens`（未声明时取
  运行时同源的 256K 默认窗口），`compaction_threshold_tokens` 仅画为环内压缩刻度/警示线；两者都只供
  展示，不参与前端运行时决策。占用读数由 HTTP 快照的 `last_valid_prompt_tokens` 恢复，并由 live
  `usage` 事件更新；全零样本不覆盖已有读数。弹窗把“真实 token 占用/可用量”与“请求构成估算”分成两条
  独立计量条：前者只使用供应商 usage 与窗口，后者只消费 `ContextUsage` 的四个运行时估算桶，按估算总量
  计算占比。前端不得从渲染行、技能元数据或字符数推算 token；reasoning 不进入后续模型请求，也不在构成
  中显示。HTTP 种子按 `last_context_usage_seq` 防止旧响应覆盖更新 live 事件。provider 限额缓存带 TTL
  并定时重取，避免设置修改后永久陈旧。
- 模型输出的 markdown 渲染集中在 `shared/ui` 的 `Markdown`（marked + DOMPurify 消毒后注入）与
  `code-highlight`（文件预览高亮）：模型输出是不可信输入，任何进入 `dangerouslySetInnerHTML` 的
  HTML 必须先经 DOMPurify；这是展示层能力，不与 Rust 侧业务逻辑双实现。markdown 排版对齐主流
  agent 画布的阅读节奏（`markdown.css`）：标题带下划线分隔（h2）、块间距 0.4em（列表 0.6em，
  聊天卡片内的紧凑节奏）、表格
  `display: block` 横向滚动不挤压画布、代码块壳带控制阴影、任务列表勾选框用主题强调色。
  Markdown 宿主（`.ark-md`、`.ark-msg__body--prose`、`.ark-reply__body`）必须是
  `white-space: normal`：marked 在块级元素之间输出换行文本节点，pre-wrap 会把每个换行画成
  真实空行、叠加块 margin 后变成"每段之间一行空行"（纯文本宿主如用户气泡仍是 pre-wrap，
  见 `reply-prose-layout.test.ts` 的钉子）。
- 一键复制由 `shared/ui/copy` 统一提供：`copyText` 封装异步 Clipboard API 与 `execCommand` 回落，
  `CopyButton` 自带 pressed→copied 反馈并阻断祖先点击；消息气泡（用户/助手）、markdown 代码块与
  输入框（草稿、排队消息）均复用该组件，不各自实现复制。代码块的复制按钮由 markdown 渲染器产出，
  原始源码放在经转义的 `data-copy-source` 属性（`data-*` 在 DOMPurify 默认白名单内），`Markdown`
  用单个委托点击处理器服务整条消息的所有代码块——流式整块替换 DOM，逐块监听会泄漏或失效。助手
  气泡流式期间不提供复制（文本仍在增长），完成后才出现；气泡复制按钮默认隐藏，hover/键盘聚焦时
  浮现。所有复制 UI 文案走 i18n 键（`canvas.copy.*`）。
- Toast 是 `shared/ui/Toast` 独占的表面：组件内用 `useToast().push`；SSE 回调、轮询间隔等非 React
  调用方（回合终态通知）用 `pushToastProgrammatic`——`ToastProvider` 挂载时注册推送句柄，卸载时注销，
  provider 未挂载期间的推送静默丢弃（无表面可渲染），不排队。不得在 feature 内自建浮层通知。
- 破坏性操作的确认必须使用 `shared/ui/ConfirmDialog`（应用内弹窗），禁止 `window.confirm`：
  桌面 WebView（Tauri/WKWebView）会静默吞掉原生 confirm——不渲染且返回真，破坏性操作会未经确认
  直接执行。ConfirmDialog 复用 `useDialogFocus` 的焦点契约，初始焦点落在取消按钮、Escape/遮罩点击
  均按取消解析（确认门闩必须 fail closed）；当前接入 Code 会话列表的项目批量删除与单条会话删除，
  设置页供应商删除使用等价的专属 `DeleteDialog`。断言位于 ConfirmDialog 与 ThreadListPanel 的
  project-actions 测试。
- 小型菜单与确认对话框的键盘焦点由 `shared/ui/focus.ts` 统一提供：菜单打开聚焦首个可用项，
  ArrowUp/Down 循环移动、Home/End 跳转、Enter/Space 激活、Escape 关闭并恢复触发器，Tab 回到触发器后
  按原生顺序离开；
  对话框初始化焦点、在 Tab/Shift+Tab 循环中显式 trap，关闭时恢复触发器。Provider 更多菜单、Provider
  删除确认与线程行菜单共用这些 hook；不得再叠 document Escape 关闭路径，outside click 仍负责指针关闭。
- 消息行带身份标识（对齐主流 agent 画布）：助手元信息行前置 18px 圆形头像盘——hairline 圆环内嵌
  `BrandMark` 的线性字形（`variant="glyph"`，14px），纯 CSS + 内联 svg 无位图（`ark-msg__avatar`）；
  此前环内是 7.5px 的 "ark" 文本字标，实际不可读，已随 `BrandMark` 移除。助手正文 `padding-left: 25px`
  与头像后的作者名对齐，形成稳定的纵向导轨。用户请求不渲染头像与「你」作者行：左对齐引用卡本身的
  2px 左竖线已表明说话者，冗余的作者标签是重复信息——卡片 meta 行退化为底部一行（时间 + 模型标签 +
  复制按钮；模型标签 `ark-msg__model` 渲染 `ThreadItem.model`，即该回合实际使用的 `provider:model`，
  缺失时省略），`canvas.author.you` 与 `canvas.author.youInitial` 键已随行为删除；助手字标 "ark" 是
  产品名，不进 i18n。
- 用户请求是**左对齐引用卡**（`align-self: stretch` + `--ark-radius` 7px + 1px 描边 + 左侧 2px
  `--ark-user-border` 竖线 + `--ark-user-message` 淡底），不是右对齐圆角气泡：`console-overrides.css`
  曾把右对齐 14px 气泡再钉一遍并覆盖 `code-session-bubbles.css`，使设计语言的"引用卡"从未真正渲染；
  该重复定义已删除，引用卡由 `code-session-bubbles.css` 唯一拥有。
- 本回合的模型耗时显示在**过程卡头部行**、紧跟步数之后（`ark-process__duration` 排在
  `ark-process__meta` 之后，故整行读作“执行过程 · 47 步 · 耗时 10分45秒”）：实测耗时是描述"本回合
  做了什么"的那一行的成本，属于摘要行，不贴最右（头部 `::after` 箭头仍由自己的 `margin-left: auto`
  独占右端），也不放进"最终回复"答案卡的右下角操作行。运行中头部标题改读“正在执行中”
  （`canvas.process.running`，参考 Qoder），耗时显示为**纯时长**（`turnClock.span`，如
  “正在执行中 · 5 步 · 2分12秒”）；结束后标题回落“执行过程”、耗时恢复带“耗时”标签的形态
  （`turnClock.labelled`，时长文案契约的钉子不变）。**没有过程卡**的回合（单轮问答、无工具/思考行）
  把同一耗时交给回复卡标题行（`ark-reply__head` 内的 `ark-reply__duration`），耗时不会因为无可折叠
  步骤而消失；两种情况都不出现在 `ark-reply__foot` 操作行。数值与会话统计条总耗时同源（同一
  `state/rounds.ts` 折叠），因此"各轮次之和 = 统计条总耗时"成立；无已记录轮次时不显示。
  **数据源是 `GET /v1/threads/{id}/usage` 的 `turn_usage`，不是 `GET /v1/debug/llm-rounds`**：后者是
  有界诊断分页（`LLM_ROUNDS_MAX_LIMIT`），长会话会把整个回合挤出单页，于是该回合没有任何行可求和，
  头部把真实十几分钟的回合渲染成「122 步 · 耗时 11 秒」。聚合路由整份日志重放并逐回合折叠，
  与线程总计同一次折叠，所以回合耗时不再取决于历史有多长。`rounds.ts` 的 `appendRound` 也按回合
  累加进已有条目（不是一个回合一行地追加），否则实时 `usage` 事件会把同一回合算两遍。
  `TurnBlock` 只订阅**自己那一行**时钟（`roundIndex` 常数时间定位），不订阅整个 `rounds` 数组：
  reducer 每个带 `turn_id` 的事件（含文本 delta）都会替换数组身份，订阅数组会让所有已结束回合块
  随每个 token 重渲染并重算耗时。
- **回合头与统计条的"耗时"读数是活跃时长（`active_ms`），不是模型调用时间之和**：服务端
  `ActiveClock` 折叠出每个回合的挂钟时间并扣除等审批/用户输入的窗口；工具执行、HTTP 重试、
  恢复退避与子任务运行全部计入——体感时长（"跑了一两小时的会话"）应与该读数一致，旧口径
  （`duration_ms`，只含模型调用墙钟）仍保留为 `RoundTiming.durationMs` 供"模型时间"类读数使用。
  运行中回合由 `liveActiveMs` 按秒延伸：从回合最新事件锚点（`turnLastEventAt`，reducer 为每个
  带 `turn_id` 的事件维护，即使尚无 turn 状态）加挂钟增量，挂起门禁出现后以最早 `requested_at`
  为上限（时钟冻结在提问时刻，不倒退、不空转）。`SessionStatsBar` 与 `TurnBlock` 共用
  `gatePendingSince`：`pendingGateCounts[turnId]` 缺失或为 0 时 O(1) 返回 `null`，不扫描门禁历史；
  计数大于 0 时才筛选该 turn 当前 `status === 'pending'` 的 approval/user input，取最早有限
  `requested_at`，已 durable resolved 的历史不参与。计数大于 0 但没有 pending 记录（例如本地已决议、
  durable SSE 未达）或没有门禁记录时，保守冻结在 `turnLastEventAt`，不向 now 延展。这只修正 UI
  活跃时长估算；reducer 的活跃时间保护与 durable 计数释放规则不变。中途打开时 `active_ms` 仍未知
  也能从有效锚点建立时钟。下一次 HTTP 刷新以服务端 `active_ms` 为准整体替换，两边永不漂移。同一
  active turn 的中途 detail 重播种沿用已折叠轮次、`turnLastEventAt` 与 `roundWindow`，不用新的 `snapshotAt`
  重置活跃时钟；只有首次播种重新建立锚点。运行中的时钟每秒
  tick 由 `components/use-clock-tick.ts` 独占（`LiveActivity` 的旧 `setInterval` 仍是独立实现，属另一
  读数）。旧运行时既无 `active_ms` 又无事件锚点时读数为 `null`：不显示，而不是伪造 `0秒`。
- 用时文案是**本地化的单位拼接**（`formatDurationWords`，读作“耗时 1时2分3秒”），不是 `m:ss` 时钟：
  时/分/秒的单位词来自 i18n（`canvas.duration.hours|minutes|seconds`），由调用方经
  `hooks/use-duration-words.ts` 的 `useDurationFormat` 注入，因此 `session-stats.ts` 仍保持无 React、
  无硬编码用户文案（与 `shared/format.ts` 的 `formatRelative` 同构）。该 hook 是单位映射的唯一宿主：
  回合头部、回复卡标题行与会话统计条三处共用它，避免同一组文案键被抄三遍后漂移；它同时给出
  `labelled`（带“耗时”标签）与 `span`（纯时长）两种形态。前导零单位省略（`45秒`、`1时2分3秒`），
  但一旦出现小时就保留分钟位（`1时0分3秒`；折叠成 `1时3秒` 会读成另一段时长）；不足一秒仍显示
  `0秒`，负值与非有限值一律钳为 `0秒`，不漏出 `NaN秒`。
  函数刻意**不叫** `formatElapsed`：`state/live-activity.ts` 已用该名表示运行中 `m:ss` 读数，同名不同
  渲染正是本仓禁止的漂移。旧的 `m:ss` 辅助函数（原 `formatDuration`）在统计条改用同一文案后已无
  调用方，随改动删除，不保留死代码。**会话统计条的总耗时与回合耗时用同一文案**，因此“各轮次之和 =
  统计条总耗时”不仅数值相等、读起来也一致。
- 工具行按主流 agent（参考 Qoder）的**时间线活动行**呈现，不再是卡中卡：过程卡 body 左侧一条
  竖直导轨（`ark-process__body::before`），每行以一枚生命周期状态节点（`ark-tool__status`）落在
  导轨上——成功绿底对勾盘 / 失败红底叉盘 / 运行中强调色旋转弧（`--ok`/`--fail`/`--live`，节点自带
  不透明底盘遮住导轨线，避免线穿过图标）。节点词汇由工具行、实时活动行与运行中过程卡头共用。
  状态节点之后是工具族图标盘（`ark-tool__icon`，read/write/exec/search 四族 + wrench 回落）与
  **本地化族标签**（`ark-tool__family`，"终端命令/读取文件/编辑文件/搜索内容/工具调用"，族判定唯一
  宿主 `toolFamily`），原始 mono 工具名（`ark-tool__name`）弱化随行供精确核对；宽度契约：族标签与
  工具名（`headtoggle` flex:none）、判定词与耗时（nowrap）不被压缩，窄宽度只由 digest 的省略号吸收
  （实测窄画布下 headtoggle 可缩曾让 flex:none 子元素溢出叠印在 digest 上）；存在文件芯片时隐藏原始
  工具名（`head:has(filechip)`），把宽度让给芯片，避免芯片被挤成只剩 padding 的空壳；折叠头部保留单行
  参数摘要（`ark-tool__digest`，取首个参数 `key=value` 截断省略，只读 `formatToolArguments` 已格式化
  文本、不新增第二套序列化）。过程卡内的工具行去掉边框/底色/阴影与 per-row chevron（整行点击即折叠
  开关，状态节点占据导轨槽），call_id 诊断字段在时间线内隐藏、成功/失败判定退化为无 pill 的安静词；
  独立工具卡（子代理查看器）仍保留上方带边框的处理。写文件类工具卡（`write`/`edit`）在头部追加
  文件芯片（`ark-tool__filechip`，需求见
  [tool-file-preview](../requirements/tool-file-preview.md)）：路径提取的唯一宿主是
  `code-session/tool-file.ts` 纯函数（只认结构化 `path` 参数，`bash` 等间接写入不猜），
  点击芯片调用 `selectFile` 把该文件送入检查器 File 面板（`.md` 自动富文本渲染）并阻断
  折叠切换；`selectFile` 是显式"打开该文件"意图，检查器收起时同时展开（只切 Tab 不展开
  曾把收起态下的芯片变成死按钮）；因此头部拆为行容器 + 内层折叠按钮（`ark-tool__headtoggle`），
  避免 button 嵌套 button 的非法 DOM；无路径的工具卡渲染不变。
  思考行（`ReasoningBlock`）同为时间线条目：导轨上一枚强调色火花节点（`ark-reasoning__status`），
  摘要读作"已思考 · <单行预览>"（流式中为"思考中"，`canvas.reasoning.done`），标签单独成 span 并
  nowrap（裸文本节点作匿名 flex item 会在窄画布竖排），预览折叠空白且不改写
  原文，全文仍逐字留在折叠体；过程卡内去掉左侧强调竖线与 chevron，由导轨与火花节点取代。
  助手**正文**里的文件路径同样可点（需求见
  [prose-path-links](../requirements/prose-path-links.md)）：`renderMarkdown` 第二参
  接收本回合 write/edit 的路径白名单（`code-session/tool-file.ts` 的 `threadWritePaths`
  投影，去重保序），DOM 后处理只把**行内 code** 且经三级解析(精确 → 归一 → 唯一 basename,
  同名多文件不升级,解析结果还原白名单原路径)命中的片段升级为
  `ark-md-filechip`（协议前缀/家目录/空格路径不升级，`pre code` 围栏不参与，
  白名单为空零开销直通）；芯片是 renderer 自产 button（`data-md-file`），
  `Markdown` 组件的可选 `onFileChip` prop 经委托点击路由到 `selectFile`
  （同一收起展开语义），`shared/ui` 不反依 feature——白名单与接线都在
  `TurnBlock`（每回合一次 `useMemo`）与 `MessageBubble` 侧；子代理查看器
  传空白名单与 no-op 回调，不产生跨线程导航。
  正文里的链接**不跟随**：渲染层是单页应用（`useViewStore` 切 scene，无 URL 路由），顶层导航会把工作区
  替换成没有任何返回入口的页面，因此 `Markdown` 的委托点击（以及中键 `auxclick`）对 `a[href]` 先
  `preventDefault`，再交 `shared/desktop.ts#openExternal`：相对引用按当前文档解析，只放行 http(s)，
  `#fragment` 仍由浏览器处理。桌面壳经 `open_external` 交系统默认浏览器、并拒绝异源顶层导航
  （见 [ark-desktop](ark-desktop.md)）；纯浏览器回落新标签页。桥接失败静默丢弃，绝不回落到窗口内导航。
- 设置页的 tuning、provider 与 MCP 都使用生成契约；MCP env/header 值只写不回读，编辑时的空
  secret 字段表示保留，不表示删除。provider 的 api key 分两路：列表、能力与诊断只显示
  `has_api_key` 与掩码 hint，而点「编辑」时单独请求 `GET /v1/runtime/providers/{id}` 取回完整条目，
  把已存 key 回填到表单（避免编辑时看起来密钥丢了）；该端点仅供设置表单使用。
  表单里的 secret 用共享 `TextField` 的 `revealable` 变体：默认掩码，可显式切换明文/掩码并带
  `aria-pressed`。provider 表单不再有 label 输入框，api_key 占据该位置；已存的 label 仍在草稿中透传，
  保存不会静默清空。
- 新增/编辑 provider 可显式查询模型目录，在用户选择后才把远端明确声明的 context window 与识图能力写入
  待保存表单；传输层对目录未声明的能力仍保持 unknown、不按模型名称猜测，也不自动提交配置。导入对话框在
  目录解析之外做上下文嗅探：优先用目录明确声明的窗口（含 `max_model_len`、`top_provider.context_length`、
  `providers[].context_length` 等别名），识别不出的模型按 256K 兜底并在候选行标注，落表后仍可逐行修改。
- 组件状态按 feature 拆分，避免重建旧 `Workbench.tsx` 巨型组件；UI 变更应进行实际浏览器验证。
- [会话首次定位](../requirements/thread-scroll.md)由 `ThreadStream` 的 `useStickToBottom` 负责。
  会话详情就绪后，`useLayoutEffect` 在绘制前用 `behavior: 'instant'` 定位到底部，跳过容器的平滑滚动。
  同一个 `ResizeObserver` 监听消息内容和滚动区的尺寸，避免逐个 token 测量布局。停在底部时由组件
  跟随最新消息，关闭浏览器的滚动锚定，防止窗口变宽或变窄时的自动滚动被误判为上翻。上翻后恢复浏览器锚定。
  「跳到最新」相对 `.ark-composer-stack` 上沿定位，避开右侧回合导航，随输入区高度变化移动。
- 会话流按回合分组渲染：一回合内除最后一条有可见文本的助手消息外的全部行（reasoning、tool_call、
  tool_result 与中间叙述）收进一张可折叠"执行过程"卡，**卡内行保持真实
  事件顺序**——中间叙述与工具调用按发生顺序穿插，不再把所有工具抽到回复之前；运行中自动展开、结束
  后自动收起，用户开关即固定；用户消息与最终回复留在卡外，运行中所有行都在卡内（尚无"最终回复"）。
  开合状态在 `use-echo-safe-toggle.ts`（`用户固定 ?? 回合是否运行`，对齐主流 UI 的
  `userOverride ?? live` 形状）：固定值只从**真实用户 toggle** 写入——原生 `toggle` 事件对任何
  open 状态变化都会异步派发（规范如此），React 18 又给每个 `<details>` 单独挂原生监听，受控渲染
  与挂载本身都会产生回声事件；钩子以"上报状态 == React 上次渲染值"识别回声并忽略（等价于 Radix
  trigger 只报用户交互的契约），否则挂载回声会把运行中的卡钉死在展开态，回合结束永不收起。
  **固定值按阶段生效**：运行中用户可以自由开合，但该固定值属于"运行阶段"，回合一旦结束即失效，
  于是已结束回合必然回落到收起态，画布上留下的是回答而不是过程；结束后的开合仍会固定（回看历史
  轨迹是持久的主动选择）。
  回合结束后，被提升的最终回复渲染为独立答案卡（`FinalReplyCard`，`ark-reply`）：对勾圆环图标 +
  "最终回复"标题行 + 全宽分隔线 + markdown 正文（答案卡样式），卡底右下角的操作行
  （`ark-reply__foot`，hover 显现复制按钮）带生成时间（`formatClock(item.created_at)`，与用户
  气泡 footer 的时钟同款），流式/中断/失败状态与气泡一致；本回合耗时只在无过程卡时由
  `ark-reply__duration` 出现在标题行（见上文），不会进入 footer；过程卡内的中间
  叙述仍是普通助手气泡，避免卡中卡。
  分组规则在 `turn-sections.ts` 纯函数中，可独立单测。回合多于一个时在画布右缘提供逐回合跳转导航条；
  每个按钮取该回合用户输入，先 trim 并把换行折叠为空格，再显示前 15 个字符，超长追加 `...`。
  没有用户文本时回退纯回合号；`title` 与 `aria-label` 共用含该预览的本地化标签。
  导航条距右缘 16px（原先 6px 紧贴滚动条）；最新回合的短横更长且用强调色，hover/focus 时在左侧浮出
  同一份标签的预览（`ark-jumprail__preview`，`aria-hidden`，指针事件关闭）。
  过程卡内默认只完整展示最近 3 条活动行（`RECENT_ACTIVITY_ROW_LIMIT`，活动行 =
  `reasoning`/`tool_call`/`tool_result`），更早的步骤折叠为一行"展开较早的 N 步"摘要。折叠
  **运行中即生效**（不只在结束后）：长回合按当前活动扫描，而正在流式的那一行按构造必然是最新活动行，
  所以始终留在尾部可见。折叠是纯展示层：`splitProcessTrace` 把 trace 切成折叠点前后的 head/tail，
  行按事件位置留在原侧、不造假 item、不改 store，用户点摘要行即展开全量 trace。`error` 与
  `notice` 行永不折叠（错误按契约渲染在中断处）；`marker=undelivered_steering` 的 Notice
  由前端按 i18n 键 `canvas.notice.undeliveredSteering` 渲染，正文仍是 steer 原文。运行中展开的状态属于运行阶段，回合结束随
  `use-echo-safe-toggle` 的阶段重置一并失效，过程卡整体收起、只留最终回答。
  会话标题行提供「评审改动」
  （`POST /v1/threads/{id}/review`，同一 202 回合信封，进度走线程事件流）；会话列表行提供「导出」
  （`GET /v1/threads/{id}/export` 快照下载，blob 触发浏览器保存）。
- 回合运行中，画布底部（注意力点）渲染一条实时活动行（`LiveActivity`）：镜像活跃回合最新的流式
  item——reasoning 显示"思考中 + 已耗时"（状态行本身是 `button.ark-liveactivity__toggle`，
  `aria-expanded` 反映展开态；**尾迹默认不渲染**，只有用户点击展开才渲染约 140 字符的尾迹
  `.ark-liveactivity__trail`），tool_call 显示"运行 {tool}"，其余流式
  item 显示"正在生成"；数据完全来自已折叠的 item 投影（`activeTurnId` + 最新 streaming item），不新增
  wire 契约、不与 Rust 双实现。动机：过程卡位于助手消息上方，画布自动吸底时它在视野外，纯思考阶段
  画布毫无变化，健康流会被误读为卡死；该行让用户能感知回合仍在推进，并在需要时按需展开推理方向
  以便 steer。展开态是行内 `useState`，按 `item_id` 作 `key`：下一个流式 item 到来时重新折叠，
  展开只属于用户点开的那一段思考。回合结束后随
  `turnState` 离开 running 而消失，历史仍归过程卡。行首的旋转弧复用工具行的状态节点
  （`ark-tool__status--live`），不再自持脉冲点。
- 后台子代理在会话列有两处常驻可见表面（参考 Qoder）：画布上方（统计条之下、滚动区之外）的
  `ChildActivityBanner` 列出本线程活跃子代理（脉冲点 + 「后台」tag + label + 实时时长
  “子 Agent 正在执行 2分49秒”，超过 3 个折叠为一条“另有 N 个”），点击任一行
  `openPanel('subagents')` 打开检查器子代理面板（终止/补充/恢复仍在那里）；composer 上方
  `ChildActivityHint` 显示“N 个任务在后台运行 · 你可以继续发消息”。这两处与常驻 `ChildRunsPanel`
  （包括隐藏的 Tab）共用 `hooks/use-child-activity.ts` 中按线程和 `childRunRevision` 缓存的完整列表。
  `seedItems` 在详情就绪时写入本次访问的 `detailOwner`，`resetItems` 清空它。切换线程时先核对
  详情归属，等待目标线程就绪后才发起一次 `GET /v1/child-runs`。`resetItems` 与 `seedItems` 都单调
  推进版本，保证切回原线程也会重读，覆盖离开期间已落在新详情水位之下的完成事件。
  `child_activity`/`child_completed` 推进版本时共享一次重读，文本增量不触发请求。面板操作成功后
  刷新同一缓存，三处同步更新。版本变化、后续刷新或最后一个订阅者离开时取消在途读取，忽略迟到响应。
  读取失败时横幅与提示保留该线程上次成功的快照，面板清空可操作行。切回线程时面板也要等本次访问
  的列表成功后才展示操作。失败不占用当前版本，下次挂载可重试。时长由 `childRunDuration` + `useDurationFormat`
  每秒 tick（仅有活跃子代理时走表）。横幅不新增 wire 契约，也不在 store 维护第二份子代理列表。
- 错误只在**中断处**展示：终态 `turn_failed` 由服务端投影为该回合的持久 `error` 条目
  （见 [ark-store](ark-store.md)），以普通 item 行内联渲染在失败回合内，历史回放一致；渲染器不为
  `turn_failed`/`error`/`transient_retry` 维护独立的"最近错误"页脚通道或常驻画布底部的错误块。
  传输层与诊断类事件（`transient_retry` 等）不产生渲染行，只留事件日志。
- 输入框「技能」面板消费线程级技能视图（`GET /v1/threads/{id}/skills`，合并 base/extra 并展示加载
  警告数，「重新扫描」调用 refresh 路由）；未选择线程时回落全局 `GET /v1/skills`。显式 `/id` 提及
  仍是唯一激活方式，不新增技能运行时字段。面板本体是浮动 palette（`SkillPalette`），有两种模式：
  - **menu 模式**：`+` 菜单打开，自带搜索框、来源/legacy 标签与重扫入口；
  - **token 模式**：在草稿中键入 `/` 唤起（`mentionTokenAt` 识别光标下的 token，词边界开闭，
    路径/URL 不触发），草稿即过滤词、无搜索框；↑/↓ 换行、Enter 选中、Esc 关闭，空匹配显示
    "没有匹配的技能"。两种模式互斥。
  - **当前实现（已选技能 chip）**：两种模式选中后 `applySkill` 都不再向草稿插入 `/id`，而是把
    id 加入 Composer 本地 `selectedSkills`（去重）并在 textarea 正上方单独一行显示 `SkillChip`
    （flex wrap；可编辑时带删除按钮）；token 模式同时从草稿删去光标下的 `/query` 片段。
    发送/steer/排队/新任务创建时由 `skill-mention.ts` 的 `composeWithSkills` 把 chip 按既有
    提及格式拼回正文前缀（`/id1 /id2 正文`），与 `splitSkillMentions` 渲染识别及
    `ark-skills::activation` 的 id 词边界匹配同形，不新增解析逻辑；投递成功后清空 chip，切换线程
    时也清空（chip 不持久化到草稿存储）。
  线程技能集缓存在 `use-thread-skills.ts`（30s TTL，模块级共享），Composer palette 与消息画布的
  提及芯片共用同一份缓存。
- 已知未接入的路由：`attachments/diagnostics`（诊断）、
  `child-runs/{id}/cleanup`、`sessions/{id}/resume-thread`（定时任务结果已直接携带 thread_id 跳转）。
  `child-runs/{id}/thread|events` 已接入子代理执行过程查看器：展开行先以 `/thread` 快照播种，
  再以 `/events` 按 `since_seq` 增量轮询（活动子代理 1.5s 一跳，终态后停止），行复用父画布的
  StreamRow 组件；该状态是展开行组件的本地状态，不进全局 store，也不随父流 token 重渲染。
  子代理 transcript 与父画布回合卡应用同一折叠策略（`splitProcessTrace` +
  `RECENT_ACTIVITY_ROW_LIMIT`，当前 3）：只显示最近 3 条推理/工具行，更早的折叠进与父画布同款
  的“展开较早的 N 步”摘要行（`FoldedProcessRow`），点击可展开/收起，错误、通知与
  用户输入（委派文本/补充指令）行永不折叠，折叠只针对模型活动与中途叙述；
  折叠展开是展开行组件的本地 UI 状态，行展开（remount）后回到默认折叠视图。
- 子代理面板（`ChildRunsPanel`）按主流 agent 任务卡风格呈现：分组头（分支 glyph + 大写标题 +
  活跃计数）+ 每个子代理一张软卡（`ark-childcard`，与工具卡同视觉体系：chevron + 生命周期状态点
  `ChildRunStatusDot`（running 脉冲 / queued 闪烁 / 终态实色）+ 标签 + mono 元信息 + 状态 chip），
  展开后是带"执行过程"小标题与实时脉冲点的内嵌查看器。每行可展开：执行过程查看器（快照+增量
  轮询）+ 行内消息输入框（普通 Enter 发送、Shift+Enter 换行、输入法组字期间的 Enter 交给输入法）
  与终止按钮。输入框按行状态复用，活动行发送
  `steer`，中断/失败行发送 `resume` 并把输入原文作为新消息（`POST /resume` 必带非空 `text`），不再提供
  无输入的"恢复"按钮——那个按钮会重跑原任务。加载/实时页脚用同一状态点词汇。列表仍由
  `child_activity`/`child_completed` 驱动的 `childRunRevision` 刷新。
- Code 使用 ARK Console shell（方案 A，当前实现）：46px 全局顶栏 + 26px 状态栏，主舞台在
  `code` 场景下是"线程列表 / 会话画布 / 常驻检查器"三列；两根侧列都可用键盘可操作的
  `ark-resizer` 拖宽（同一 `usePanelResizer` 原语按 `anchor` 分左/右锚定，右列拖其左缘、
  向左拖变宽；宽度存 `workbench-slice` 的 `leftWidth`/`rightWidth`，上下限 200–640px，
  默认 272/392px，检查器收起时不渲染 resizer；响应式断点只设 `max-width` 上限不覆盖拖后的
  宽度）；左列展开态右下角有「隐藏会话」收起按钮（`toggleLeft`），收起后经 26px 边轨按钮
  （`console-sidebar-tab`）恢复；顶栏承载工作区、Git head、运行态、
  主题切换、设置与 ⌘K 入口，状态栏承载连接、工作区、变更数与
  版本（上下文占用唯一的常驻展示是输入框工具条上的上下文环，状态栏不重复）。曾有的 52px 活动栏已
  删除：其场景切换全部有就近入口（会话列表新建、会话标题评审、⌘K、检查器 Tab），唯一独占的设置
  入口移入顶栏右侧；顶栏不展示模型（会话模型以输入框 pill 为准，顶栏曾显示的运行时默认模型易
  误读）。会话搜索和最近/
  归档切换只过滤已加载的 `ThreadSummary`，不新增搜索 API；会话列表按服务器权威顺序渲染
  （archived 优先级靠后、`last_event_at ?? updated_at` 降序），行内时间显示同一活动键；活跃会话的
  忙碌标记来自实时事件流（`turn_started`/终态事件驱动 `activeTurnId`），其余已加载行由 5 秒轮询
  `GET /v1/threads` 的 `running` 标记驱动；`applyRunningFlags` 保持纯语义（集合成员=忙碌、缺席=
  空闲），活跃回合在途时由 `use-thread-running.ts` 的 poll 把活跃 id 重新加入集合来防在途旧帧闪灭
  ——slice 内不得再放"缺席保留"分支，否则后台行永远无法靠服务端 idle 清除，转圈只能靠点开详情停。
  行图标与 `is-running` class 取 `running || children_active` 的并（`ThreadListPanel.tsx` 里一个
  局部 `threadBusy` 变量是唯一判定来源，行 class、bolt 图标与无障碍文案都由它推导）：后台子代理
  比父回合多活时该行仍显示忙碌而不是空闲 chat 图标，忙碌文案区分两种原因——`thread.row.running`
  （"模型正在回复…"）与 `thread.row.childRunning`（"子 Agent 正在执行…"），挂在 mark 的
  `role="status"`/`aria-label`/`title` 上，使读屏与悬停都能分辨。`children_active` 由同一 5 秒
  轮询驱动，但走独立入口 `applyChildrenActiveFlags(parents)`（成员=有活跃子运行、缺席=无；行对象
  未变时不换引用），只影响这处展示：`applyRunningFlags`、`setThreadRunning` 与完成 toast 的
  busy→idle 边沿仍只看 `running`，后台子运行不会让已结束的回合推迟弹出完成通知。
  回合终态（`turn_completed`/`turn_failed`/`turn_aborted`）弹出一次 toast 通知（`turn-end-toast.ts`，
  文案带会话标题）：被订阅线程由 SSE 终态事件即时触发，后台线程与其它窗口的回合由列表轮询的
  busy→idle 边沿触发；两侧用终态事件的 durable `timestamp`（即行上的 `last_event_at`）做同一键去重，
  同一回合最多提示一次，之后重放/再轮询不再提示。桌面壳内窗口**失焦**时同一终态边沿还经
  `shared/desktop.ts` 的 `postSystemNotification`（`notify_session_event` 命令）发一条系统级通知
  （Windows toast / macOS 横幅），标题用 `thread.notify.os.*` 键、正文复用 toast 文案；焦点在投递时
  采样而非监听器维护，系统投递失败（返回 `false`）静默回退到已弹出的应用内 toast，点击通知不产生
  任何路由。浏览器（非桌面壳）中该调用降级为 no-op，行为与原先只有 toast 时一致。客户端只在**回合边界**推进活动键并随之重排：用户发消息
  （`turn_started`/`turn_steered`）与回合终态（`turn_completed`/`turn_failed`/`turn_aborted`）；
  delta、工具调用、gate 等回合内事件只推进行内 `last_seq` 水位，detail 播种（点击会话触发的
  `GET /v1/threads/{id}` 重载）也不同步行内活动键——否则被订阅（即被点开）的运行中会话会持续
  压过其它行，多会话并行时表现为"点开谁谁置顶"。行内活动键的陈旧由下一次列表刷新（服务器权威）
  纠偏。Plan、Changes、File、Terminal 是常驻
  检查器的 Tab（收起用 `hidden` 保挂载，面板草稿与服务端读模型不得因折叠丢失），不再使用带
  遮罩的浮动抽屉。目录中可用的面板**常驻挂载**，非活动面板只加 `hidden`（不进可访问性树、
  不参与命中测试），因此切换 Tab 不再卸载其它面板——展开的差异行、终端条目与 Plan 草稿跨 Tab
  保留。Tab 条按两组渲染并各带组标签：「会话」（变更 / 计划 / 子代理）与「工作区」
  （文件 / 终端），各组是独立 `tablist`（`workbench.slot.groupSessionAria` /
  `groupWorkspaceAria`）；此前第四个 Tab 用字面 `│` 前缀做分组，在标签里读作杂字符，已删除。
  中栏最小宽度 480px（原先 320px 会把会话挤成不可读的一列）；窗口宽度 ≤1180px 时左列在**进入**该区间
  时自动收起一次，之后不再自动展开——用户在窄窗口里重新展开的选择不会被效果再压回去，且"已自动收起过"
  这一事实按页面会话存活：进出 `settings` 等全屏场景会卸载 `WorkbenchLayout`，不得因此把返回工作台
  当成再次进入窄区间而重新收起。`review`、`new`、`settings` 是同一 shell 下的全屏场景，由 `view-slice` 的 `view`
  选择；`commandOpen` 控制 ⌘K 命令面板。设置场景的返回不依赖记忆 ⌘K：顶栏右侧齿轮按钮按场景
  变义——工作台下是「设置」入口，settings 场景下变为「返回工作台」（`console.top.backToWorkbench`，
  undo 图标）；设置页自身 hero 行右缘还有常驻「返回工作台」按钮（`settings.backToWorkbench`，
  所有 section 可见），两处都直接 `setView('code')`。顶栏左侧品牌区是 `BrandMark`（22px 强调色方块 +
  反白 A 字形）加右侧 13px 半粗 "Ark" 字标（`.console-brand`），它同时是 home 控件：任意场景下点击都
  `setView('code')` 回到会话列表工作台（复用 `console.top.backToWorkbench` 作为可访问名）。
  此前把三个字母塞进 22px 方块（`.console-mark--word`）导致字形拥挤，已随 `BrandMark` 移除。
  顶栏右侧按钮组在主题切换前还有「帮助」下拉菜单（`HelpMenu`，`console.top.help`）：只读展示
  `runtimeVersion ?? healthVersion`（复用 `useRuntimeStatus` 写入 store 的版本，不另起轮询，缺失显示 `—`），
  并提供「打开日志目录」（`console.help.openLogs`）调用 `POST /v1/runtime/log-dir/open`
  （`features/console/api/help-api.ts`），成功/失败用 `useToast` 给出本地化提示，请求在途时防重复提交；
  再次点击、外部 `pointerdown` 或 `Escape` 关闭菜单（见[帮助菜单需求](../requirements/help-menu.md)）。
  `BrandMark` 由 `shared/ui` 独占：`variant="tile"` 用于顶栏与新任务页 kicker，`variant="glyph"`
  （无底板线性版）用于命令面板空态与助手头像等小尺寸位置；它不带用户可见文案（svg 为 `aria-hidden`），
  调用方自带可访问名。顶栏上沿有一条贯穿全宽的 2px 强调线（`box-shadow: inset 0 2px 0 var(--ark-accent)`，
  不占布局高度），是全局唯一的品牌识别元素。`new` 场景（新任务页）的输入区**就是会话
  输入框本体**（`Composer`，`threadId = null` + `onPendingStart`）：工作空间 / 模型 / 权限 /
  推理强度 pill、附件与技能提及在会话存在前全部可用——pill 的选择写入页面的暂存覆盖
  （`stagedRuntime` / `onStagedChange`），附件仍走 `/v1/attachments` 上传，草稿存于 store 的
  保留键 `NEW_TASK_DRAFT_KEY`（与线程 UUID 命名空间隔离）。页面不再提供 Code/Plan/Review 模式
  卡片（变更审查仍从 ⌘K 命令面板进入）。发送是一次完整投递：
  `POST /v1/threads`（staged workspace 经服务端 validate 种为覆盖）→ `PATCH /v1/threads/{id}`
  （其余覆盖）→ 逐个关联附件 → `POST /v1/threads/{id}/turns`（首回合），投递成功才清草稿与
  暂存覆盖并 `setView('code')` 跳入工作台。首轮命令由 code-session 负责。
  只要取得新线程 ID 就登记到会话列表。准备失败时没有保证空线程的条件删除接口，因此不自动清理。
  派发失败只核对详情和活动回合，Goal 同时读取计划。用户确认后仅向核对为空的原会话
  重试相同普通请求，复用原请求键。派发前在当前标签页 sessionStorage 只记录线程 UUID 和 Goal 标记，
  成功或用户解除关联时移除。原始请求与附件引用保留在内存，整页重载只恢复草稿与只读核对入口。
  页面离开后到达的成功回执仍可清理本次草稿，不能抢回视图或选中线程。
  该路径不受 `streamStatus` 闸门约束（尚无流可订阅），仅 `sending` 阻塞。
- 会话列表按项目分组渲染（`thread-projects.ts`：先按会话**实际生效**工作空间聚合，
  无 override 会话回退运行时 active root，active 组置顶）。**项目组只在确有归属会话时渲染**：
  active root 组同样如此，删光某项目下的全部会话（🗑 批量清理或逐条删除）后该项目组随之消失，
  不留无法操作的空壳组。项目组头部提供两个随 hover/focus 显现的
  动作：➕ 在该项目下新建会话——把项目路径经 `POST /v1/threads` 的 `workspace` 字段提交，服务端经
  `WorkspaceService::validate` 校验后作为该线程的 workspace 覆盖种子，新会话即落在该组；🗑 批量清理
  该项目下已结束的会话——`DELETE /v1/threads?workspace=…` 一次调用，"已结束"由服务端权威判定
  （turn 注册表 + 持久日志折叠，重启后仍准确），运行中线程按行跳过并在响应 `skipped` 中回报
  `conflict`，前端以确认框 + toast 呈现结果（确认框是 `shared/ui/ConfirmDialog` 应用内弹窗，
  见"共享原语"一节——原生 `window.confirm` 在桌面 WebView 中被静默吞掉，不可作为确认门闩），
  被删行经 `removeThread` 折叠出列表，下次刷新仍是权威。
  默认项目组（无 override 且无 active root）不提供这两个动作。
- 视觉样式只消费设计令牌：暗色"碳黑"（Carbon）为默认主题（`preferences.ts` 默认 `theme: 'dark'`），色板在
  `styles/tokens.css`，浅色"日光"（Daylight）覆盖在 `styles/theme.css`，**能量色预设**在
  `styles/accents.css`，聊天背景层在 `styles/backdrop.css`，字号/间距/圆角档位在 `styles/scale.css`，
  共享原语样式在 `styles/primitives.css`，由 `styles/global.css` 聚合引入；圆角与阴影分级都在令牌层定义。
  组件 CSS 出现字面 hex/rgba 色值属于破坏主题对等性的检视阻断项，`check-hard-rules.mjs` 的
  `css-token-colors` 现在会直接拦截（此前 `settings-trace.css` 的 trace 甘特图带着四个 Tailwind 默认色，
  暗色下不可控；数据可视化序列改用 `--ark-chart-*`，它们不是状态色）。字号同理由 `css-type-scale` 拦截：
  组件 CSS 只允许 `var(--ark-fs-*)`、`var(--ark-size)`、`inherit` 或 markdown/diff 内部的相对 `em`，
  字号档位见下方"语言、字号和主题"条目。
- **能量色（accent）是主题的第二个维度**：每个预设只声明六个值——两个渐变端点与压在渐变上的墨色，
  暗色与浅色各一套（`--ark-preset-*` 命名调色板，volt / ignite / pulse / ion / aurora / glacier）。
  其余 accent 族令牌（wash、hairline、glow、selection、composer focus、背景皮肤）全部由
  `color-mix()` 从 `--ark-accent` 派生，因此换预设一次重绘全界面；`custom` 预设读 provider 按所选颜色
  算出的六个内联变量（第二端点取色相偏移兄弟色，墨色按相对亮度取黑/白，浅色侧压到可读亮度带）。
  状态色（ok/warn/error）是固定色相，**不随预设变化**——红色错误在每个预设里都必须还是红色。
  设置页色板用 `.ark-accent-swatch[data-ark-accent]` 在自身元素上重映射 accent，因此可以预览未启用的预设。
- **视觉语言是"赛车遥测台"（ARK // APEX）**：碳黑底、每套主题一条高压能量线、标题与数字用窄体展示字
  （`--ark-display`）、状态性控件切角（`clip-path` + `--ark-chamfer*`）、1px 硬边框定义层级。
  渐变只用于"状态"（主行动、激活、运行中），不做装饰；唯一的编排动效是回合运行中的能量线扫光，
  其余动效只响应用户动作。切角与渐变每屏最多一两处，其余保持克制——这是工作台不是海报。
  圆角四档（控件 3 / 卡片 6 / 面板 10 / 对话框 14）之外只允许 999px pill；`--ark-radius-md` 此前被子代理行与
  steer 输入框引用却从未定义（那两处圆角实际渲染为 0），现已在 `scale.css` 补齐。阴影三档为 control /
  card / float（`--ark-shadow-ctl` / `-card` / `-float`），`--ark-shadow-1` 与 `--ark-shadow-2` 是仍在使用的
  旧别名。用户消息是左对齐引用卡而非右对齐气泡。折叠摘要只有一种形态（`.ark-checkpoint` / `.ark-reasoning` /
  `.ark-answeredgate` / `.ark-foldedtools` 共用 1px 实线 `--ark-border-muted` + 卡片圆角 + hover
  `--ark-bg-hover`）；虚线边框只保留给"继承/外部"语义（`ark-stream__inherited`）。过程卡时间线导轨用
  `--ark-border`（此前 `--ark-border-muted` 与 `--ark-bg-raised` 只差 1.03:1，导轨实际不可见）。
  shell 专用的 `--console-*` 令牌与 diff 语法色 `--tk-*` 同样在 tokens/theme 两侧定义。顶栏的工作区与 Git 信息使用无边框紧凑
  记录，运行态只保留状态点与文字；状态栏分两组（连接/工作区/变更 一组，版本/命令入口 另一组，
  组间用 1px 竖线分隔），不再串联点号。会话列按项目 ledger 分组：项目标题只显示名称、计数与 hover/focus 动作，完整路径留在 title；
  会话选中态复用执行时间线的左侧 2px 状态轨，不使用绿色标题、ring 或阴影；行内 seq 不进入视觉层，
  fork/归档保留紧凑标记，kebab 仅在 hover/focus/选中时显现（无 hover 设备常显）。设置页当前实现使用带图标的分组分类导航（基础/能力/自动化）与同样的左侧选中轨；内容区是 max 940px，
  hero 下方有只读运行时概览条；「通用」页按默认模型、工作区、外观与语言三张卡片顺序展示，随后保留运行时信息与日志级别卡片。
  默认模型选择器展示 `default_provider_id` 与 `default_model`（无 pin 时才回落到该供应商条目的 `model`），
  选择后直接折叠变更接口返回的同一份列表，不得在 pin 已写入时仍显示供应商存储模型。
  其余 section 仍沿用统一卡片外壳与原有表单逻辑。设置页供应商列表按紧凑行组织，嵌套编辑表单仍使用微底色凹井。共享字段采用 7px
  圆角、无投影、3px 焦点环；运行/成功/当前统一为绿色状态点，错误与警示只用于对应状态。640px 以下
  顶栏隐藏 Git head 与搜索文案、命令快捷键，只保留图标入口；会话菜单按渲染后的实际高度测量翻转方向，并做视口左右夹取，
  避免底部的删除项落到视口外；相关断言位于 ThreadListPanel.menu-placement.test.tsx。设置页移动端保留横向导航，480px 以下返回按钮收为图标；二维码保持固定白色衬底，由两侧主题都定义的
  `--ark-im-qr-surface` 提供，避免暗色主题破坏可扫描性。
- 设置页供应商表单用单个「导入模型」入口合并目录查询与批量导入（按
  arkd 能力面收敛）：点击即拉取远端目录并弹出选择对话框，候选来自目录与粘贴输入（每行一个 id，服务无
  /models 时使用）；已存在的 id 标记且默认不勾选，确认后并入表单清单。导入时自动嗅探上下文窗口，识别不出
  用 256K 兜底（`DEFAULT_PROVIDER_CONTEXT_WINDOW_TOKENS`），默认 `model` 为空时由首个
  候选行回填，命中默认模型的行把元数据镜像到条目级字段。目录入口之外，清单区常驻一个手动「新增模型」
  行（输入 id 回车或点按钮落表）：导入对话框只有目录查询成功且非空才可达，没有该入口时，无 /models
  路由或查询失败的供应商无法手工登记任何模型。手动新增不假设远端元数据——新行不带窗口/识图值（unknown
  即 unknown），不套用 256K 导入兜底；默认 `model` 为空时首个手填 id 回填为默认模型，与默认模型或
  清单重复的输入是 no-op 且保留输入文本供修正。
- 设置页供应商区（当前实现）：左侧列表每行为首字母头像（右下圆点表示 enabled）+ 名称 + 默认模型，只显示一个状态标签（优先级：已禁用 > 默认 > 运行中），列表只展示脱敏后的 api_key 提示与摘要，不暴露完整密钥；列表项点击先在右侧详情展示当前供应商。右侧详情头部只放「测试连接」「编辑」两个主操作，「设为默认」「删除」收进「更多操作」菜单；删除必须经确认弹窗，删除默认供应商时弹窗写明跟随默认的会话将无法启动。详情区依次为统计卡（接口协议 / 模型数 / 上次测试）、连接（base_url + 按 endpoint_format 拼出的实际请求地址预览 + api_key 掩码）、模型表格（首行即默认模型）与最近测试。编辑/新建表单顶部为「← 返回」，按基本信息 / 连接 / 模型三段分组，endpoint_format 用分段按钮，base_url 下实时显示实际请求地址，底部操作栏「测试连接 / 取消 / 保存」；表单复用 `ProviderForm`，保留导入与手工新增模型交互。表单不提供「默认」单选列，仍保持首行即默认模型。实际请求地址的路径映射仅用于展示，真实拼接仍由运行时负责。默认供应商决定所有未显式覆盖的会话实际使用的模型，切默认必须是显式动作（右侧详情「设为默认」或「设置 → 通用」的默认模型选择器）：保存只登记条目，`make_default` 恒为 false，不提供"保存后设为默认"勾选，否则新增一个供应商就会把所有跟默认走的会话静默切到新通道。
- Provider 编辑读取由单调 `editRequestSeq` 与当前 provider id 共同保护：关闭、切换、新建、打开或确认删除
  都使旧读取失效，成功与失败落地前都要求票最新且返回 id 与所选 id 一致。表单只从完整 `ProviderEntry`
  播种，保留 `api_key`、`headers`、`max_tokens`、`temperature`，不再用脱敏 `ProviderView` 固定清空高级字段。
- 模型清单占满设置网格的一行，窄窗口允许换行。每个对话模型都能编辑 ID 和上下文窗口，并按
  「识图」「语音」「视频」的顺序独立勾选能力。批量导入的候选行提供相同选项。手动新增只需输入 ID，
  加入清单后在该行勾选。首个对话模型为供应商默认模型，移除后由下一行接替，并保留该行的窗口和能力。
- 默认模型的窗口和识图声明写入条目级 `context_window_tokens` 和 `supports_vision`，其他模型写入各自的
  `ProviderModelInventoryItem`。勾选「语音」将 ID 加入 `speech_models`，仍保留该行的对话配置。
  「视频」仅通过 `video_models` 保存和展示，不改变附件发送。供应商详情按 ID 展示，一个模型只计一次。
  「高级选项」单独维护仅转写的模型，并保留供应商级 `headers`、`max_tokens` 和 `temperature`。
  供应商编辑页有语音候选时展示一个转写协议选择器。表单只读写完整条目的可选 `speech_protocol`，
  旧条目缺省时显示自动，未改动则继续省略。自动选择由运行时解析，前端不猜测实际接口。
  保存时表单提交完整的 `models`、`speech_models` 和 `video_models`，空数组清空对应清单。
  目录查询用独立的 `catalogBusy`，不锁定表单其余字段。
- 会话运行时覆盖停靠在输入框区（`.ark-composer-stack`），不再占据会话标题区：供应商/模型、权限档位与
  推理强度是输入框工具条上的即时选择器（`ComposerRuntimeControls`），打开菜单时重读
  `GET /v1/threads/{id}`，改动经 `PATCH /v1/threads/{id}` 的 `runtime` 覆盖立即保存；后端按字段合并、
  无清除语义，因此不可清除的字段不提供"未设置"选项，`reasoning_effort` 空串即"跟随默认"
  （协议映射见 [ark-llm](ark-llm.md)）。
  **pill 的标签一律来自"当前选中的会话"的覆盖，而不是打开菜单时才读的那份**：会话切换会重挂载输入框
  （`key={threadId}`），pill 的局部状态随之销毁，因此覆盖存在会话 store 的
  `threadRuntime[threadId]` 上（`state/threads-slice.ts`），初始写入方是 `useThreadStream` 的
  detail 播种（`GET /v1/threads/{id}` 已带 `runtime`），pill 通过 `hooks/use-thread-runtime.ts`
  只读缓存并在菜单打开时重载。detail 与所有 pill 共用 store 持有的
  `threadRuntimeGeneration[threadId]` 请求票：每次重载递增，只有最新同线程票能写入，旧响应或旧错误
  不得覆盖/提示新状态，不同线程互不影响。
  这样一次切换只产生一次详情读取，且在菜单打开前标签就显示本会话的模型/权限/推理强度；
  未写入该键（尚未读到详情）时标签回落运行时默认（默认供应商 + `default_model` pin，无 pin 才用条目 `model`），绝不残留上一个会话的值。
  同一组 pill 在新任务页（无会话）读写页面的暂存覆盖而非线程记录（见上方 `new` 场景条目），
  提交时机是任务启动而不是选择动作。
  工作空间、上下文结构和手动压缩也收进同一排工具条，不再有展开式详细面板：工作空间 pill 直接列出
  `GET /v1/workspace` 的 active / recent 项目，点选只经 `PATCH /v1/threads/{id}` 写成本会话覆盖；
  「新增项目空间」调用 `POST /v1/workspace/pick` 与 `POST /v1/workspace/validate` 后同样只 PATCH 当前
  线程，不调用全局 `POST /v1/workspace/switch`。活跃回合时禁用选择。全局 switch 仅由设置页和 Changes
  面板承载。上下文环弹层展示工具、系统提示、技能、消息、思考、检查点、其他的**结构占比**（渲染行数
  与字符数）；总量取最近一次权威 `usage` 事件中 `prompt_tokens > 0` 的读数，全零样本照常
  计入调用数与累计 token，但不覆盖最近一次有效上下文占用；环分母取所选模型真实 context window，
  压缩 threshold 只作环内刻度。分母经 `use-context-limit` 从
  `GET /v1/runtime/providers/context-window` 按**生效模型**（线程/新任务页覆盖对，缺省即默认供应商 +
  pin/存储模型）取数，缓存键是 `(provider_id, model)` 对；不再读 `GET /v1/runtime/providers` 的默认
  条目级窗口，切换模型后分母立即跟随（该接口返回的 `context_window_tokens` 仅作设置页展示）。token 估算的唯一宿主仍是 `ark-agent::TokenEstimator`，前端不重算
  token。弹层内「压缩上下文」直接调用
  `POST /v1/threads/{id}/compact`。共享 `ModelProviderMenu` 提供「供应商 → 模型」二级菜单与搜索，
  会话输入框用 `variant="flyout"`：供应商列表常驻、hover/focus 浮出独立滚动的模型卡，避免长模型
  清单挤占输入框；推理强度留在菜单 footer；所有选择打开时重读线程覆盖、写入仍走 `PATCH`，且只提交
  用户本次修改的字段，省略字段由服务端合并保留。设置页使用生成契约提供同一全局权限，展示“永远询问”
  “仅工作区修改”“完全访问”三档。
- 会话标题下方有紧凑统计条（`SessionStatsBar`）：轮次来自整线程 usage 快照，模型调用数直接读
  store 的 live 聚合；耗时是 store 的每回合活跃时长折叠（`state/rounds.ts`：HTTP 快照播种、live
  事件按最新事件锚点延伸，快照权威覆盖 live 估计），不把工具执行、重试或子任务运行排除在外，
  但审批/用户输入门禁等待不计入；本地决议成功只更新展示状态，pending gate 计数保留到对应
  SSE 决议事件才释放，避免回写早于 SSE 时把用户等待误计为活跃时长；
  并展示 prompt/completion/total tokens、`cache_hit_rate` 与 `cost_usd`：命中/未命中计数齐全时展示
  真实值；聚合含近似样本（`cache_hit_rate_approximate`，带图请求推导 miss）时以"缓存命中 ≈X%"展示
  并在 title 说明近似来源，不再因带图输入隐藏缓存角标。它不读取诊断分页，
  调用数不是 `truncated` 下限。请求失败保留上次已验证数值。尚未取得整线程用量时轮次显示“—”，
  只有快照确认零轮时才显示 0。请求结束后仍无快照时提示“历史用量不可用”，已有实时样本则标明
  “仅实时用量”。实时样本已计入聚合，失败路径不再重放。运行时版本、SSE 状态、数据目录
  等诊断信息不能占据主任务层级，必须退为状态详情或提示信息。
  **默认折叠**：条内只有「轮次 / 调用数 / 耗时」三项摘要加一枚 ▸（`ark-stats-bar__summary`，`aria-expanded`
  切换），token、缓存命中率、费用、速度与压缩摘要收进展开态——会话中途真正要读的只有"做了多少、用了多久"；
  流错误不参与折叠（它是可操作信息，不是统计）。
- 设置页的分类导航是 `web` 内本地状态，只决定既有 section 的可见性；每个 section 仍独立持有既有 hook，
  不把 provider、MCP 或 runtime 配置逻辑回流到 Code 会话状态或 `ark-agent`。
- **当前实现**。听写和对话共用供应商地址。听写默认使用供应商密钥，在高级选项指定 `api-key` 或 `x-api-key` 时优先使用该认证头。对话菜单只读取 `model` 和 `models`，
  保留同时支持语音的对话模型。仅转写模型不进入对话菜单，纯语音供应商没有默认对话模型。
  「通用」并列显示默认模型和默认语音模型。后者只列出已启用供应商的语音模型，可选择系统听写。
  切换语音只提交供应商 ID 和模型 ID 或空值，列表、选择器均不接收完整密钥。
  自定义转写在停止录音后发送到所选服务，切换在下次听写生效。
- `TraceSection` 的线程选择与手动重新统计共用同一 request generation 与 `AbortController`。新选择、
  重新统计或卸载都会 abort 旧请求；成功与失败落地前同时校验 mounted、generation 及 requested/selected
  thread id，防止 A 的迟到响应覆盖 B，即使 transport 忽略 abort 也不例外。
- 运行调优参数按运行时语义分组呈现（回合与 token / 工具保护 / 上下文与压缩 / 流式传输 /
  权限档位），wire 键保持 `TuningSettings` 不变；子代理文案同样对齐（启用子 Agent 委派、单会话并行
  子 Agent 上限）。`SubagentSection` 直接展示运行时 `auto_continue` 与 `default_background` 值，两者默认均为
  `true`；中英文说明明确主会话默认后台委派并自动汇总，关闭 auto-continue 后只保留通知、等待用户再次
  输入，不在前端另算默认策略。设置页「插件中心」支持本地安装、打开应用、更新插件包、重载、启用、停用和卸载。页面读取
  `GET /v1/runtime/capabilities`（能力 pills 与
  页面/面板目录计数）、`GET /v1/runtime/plugins`（插件贡献与失败/跳过警示）、`GET /v1/runtime/tools`
  （消费生成的 `RuntimeToolsReport` 和 `RuntimeToolEntry`）。`/v1/runtime/tuning` 与 `/v1/runtime/model-providers` 是运行时的 501 占位路由，不是缺口。
- **当前实现**：`Composer` 统一处理 Enter 与按钮提交，路由目标命令、排队、新建会话、普通发送及追加。
  `ComposerEditor` 管理光标、技能候选与草稿镜像，`ComposerAttachments` 复用同一上传管线处理文件选择、
  粘贴和拖放。`ComposerQueue` 按队首 ID 串行投递，`ComposerToolbar` 的插入和投递菜单与运行时选择器
  复用 `useDismiss` 处理点击外部和 Escape。提交成功只清除本次快照对应的草稿、技能和附件。
- **当前实现**：Windows 和 macOS 桌面使用同一套 `ComposerDictation` 控件。仅当 `shared/desktop.ts`
  的 `dictation_supported` 返回 true 才显示麦克风，普通浏览器和旧壳隐藏入口。用户点击后才通过
  `DictationProvider` 启动普通话听写。听写条在监听期间每次请求完成后等待 90 ms，再按本次
  `sessionId` 请求 `dictation_progress`，同一时间仅有一个请求在途。时长、最近 40 个真实音量采样
  和临时预览只在听写条更新，静音显示基线。预览不进入草稿、会话或持久化。旧壳没有进度接口时
  保留手动结束。可点方形停止图标或「结束」，也可在说完后停顿约两秒等待宿主自动收尾。
  收尾时停止轮询，保留取消入口。最终文本只从原启动请求读取并追加到
  当前线程或新任务的最新草稿，保留期间的手工修改。录音与等待结果时允许编辑，阻止提交和队列排空。
  Esc、取消按钮、切换会话、离开页面和卸载均撤销当前听写，按会话标识隔离迟到结果。
  未授权、设备缺少本机听写能力或识别失败时显示本地化提示。宿主进度标记 `service=true`
  时隐藏文字预览，提示录音结束后由宿主向自定义服务发送音频，失败不回退。渲染层不读取音频，
  文本沿用本地草稿保存机制，只有用户手动提交后才发送。
- **当前实现**：桌面语音会话复用同一听写桥、普通首发和追加流程。语音会话生命周期属于
  Composer，录音、请求回执和播报分别按识别 ID、会话/回合 ID、AbortSignal 隔离。
  只把语音识别的最终文本当普通消息发送。新建会话收到回执后，把对应会话和回合 ID 临时交给
  目标编辑器一次，不写入本地存储。等待首轮时，空闲详情不能证明任务结束。只接受对应回合的终态
  或详情中的已完成助手正文。语音对话由前台编辑器按句编排，模型仍走普通文本协议。
  「通用」的本机偏好 `voiceReadAloud` 是朗读默认值，只有布尔值 `true` 表示默认开启。
  状态栏「播报」可临时覆盖该值，包括显式关闭。覆盖值由 `useVoiceChat` 在内存中维护，
  首发回执到达时通过一次性交接传给目标编辑器，不持久化。退出或切换线程即清除。
  关闭时直接续听，不访问语音合成服务，不提示缺少声音。朗读中关闭会取消
  当前播报并恢复监听。开启后只选系统提供的本地中文声音，过滤代码块、链接地址和常见日志，单次最多 240 个字符。
  手动切换至文字或附件会结束语音会话。纯附件消息自动使用本地化说明以满足非空文本校验。
  具体交互见 [桌面需求](../requirements/desktop-shell.md)。
- 输入框在活跃回合提供两种非中断动作：「追加」（steer，立即注入下一轮）与「排队」（本地暂存为
  chips，空闲且 SSE `open` 时按顺序自动发送）；只有 `ApiError` 的 408/425/429/5xx 视为可重试，
  每 500ms 重试。队列 drain 把 409 也视为可重试：终态 SSE 可能早于回合槽位释放，此时 409 是收尾窗口
  而不是“用户又发了一条”。手动发送仍把 409 当失败并保留草稿。其他状态及非 `ApiError` 的网络/传输异常均为永久失败，保留在队列但不自动
  重试，直至用户编辑或逐条移除——传输异常可能发生在 arkd 已接受回合之后，无幂等契约时重发会重复
  用户工作；纯本地状态不进 wire。
  发送路径在附件关联的 `await` 之前用本地闸门挡住第二次提交，避免同一 steer 入队两次。
  附件在活跃回合同样可添加（+ 按钮、textarea 粘贴图片、拖拽文件均可用）：steer 与发送共用同一
  「先 `POST /v1/threads/{id}/attachments` 关联、后投递」流程，steer 携带 `TurnRequest.attachment_ids`，
  服务端授权失败走命令错误提示且不清空 chips；「排队」只排文本、附件保留待下一次投递。粘贴/拖入的
  文件走与 + 按钮相同的上传管线（20 MiB 前端上限），剪贴板图片不内联进草稿文本。拖放放置目标是整个
  输入框容器（`.ark-composer__box`，不只 textarea）：`dragover` 仅在拖的是文件（`types` 含 `Files`）
  且可编辑（与 + 按钮同一 `canEditComposer` 门槛）时 `preventDefault` 并高亮；`dragleave` 用
  `contains(relatedTarget)` 区分在子元素间移动与真正离开，避免高亮闪烁；无文件的 drop 忽略，
  文本拖拽保留浏览器默认。桌面壳（ark-desktop）建窗口时调用
  `WebviewWindowBuilder::disable_drag_drop_handler()`：Windows 上 Tauri 默认以原生层接管 WebView2 的
  拖放来产生 `DragDropEvent`，会把 drop 事件吞在页面之外，不禁用则 HTML5 拖放（含本输入框）在桌面端
  完全失效；壳内无 `DragDropEvent` 消费者，禁用无副作用。
- 未发送草稿按线程保存在 store（`runtime-slice` 的 `drafts: Record<ThreadId, string>`，`setDraft`/
  `clearDraft`）：Composer 因 `key={threadId}` 在切换会话时重挂载，textarea 不持草稿，挂载时从
  store 恢复本线程草稿，输入即写回（受控 textarea）。发送成功仅清除与已发送文本一致的草稿条目，
  发送失败或被闸门拦截（`sending`、SSE 非 `open`）时草稿原样保留；排队动作把文本移入
  `runtime-slice` 的 `queuedMessages: Record<ThreadId, QueuedMessage[]>` 并清掉对应 store 草稿，因此
  `key={threadId}` 重挂载后仍按线程恢复且不串会话。每条消息有独立 ID，重复文本不合并，移除与
  迟到完成都按 ID 匹配队首。队列只存内存、不进 wire 或 localStorage；自动排空以
  `send(text, [])` 投递，同一时刻只发送一个队首，仅在服务端接受后按 ID 移除；仅明确可重试的
  `ApiError` 408/425/429/5xx 在 500ms 后重试，永久失败暂停该队首并保留消息。SSE 断开时暂停、恢复
  `open` 后继续，不依赖再次出现 live→idle 边沿。已选附件继续留给
  下一次投递。新任务页的无会话 Composer 把草稿存在同一条 map 的保留键
  `NEW_TASK_DRAFT_KEY`（`'new-task'`，与线程 UUID 命名空间隔离），随同一条 localStorage 镜像
  持久化。草稿只存内存、不进 wire；`state/draft-storage.ts` 把同一映射镜像到
  localStorage（键 `ark.composer.drafts`，≤100 条、单条 ≤100k 字符，读写失败静默降级），`main.tsx`
  渲染前 `hydrateDrafts()` 恢复——渲染器整页重载（arkd 重启拖垮连接后外壳重开窗口、HMR、崩溃）
  对用户即"某个会话完成后其它输入框全被清空"，因此草稿必须跨页面存活；store 仍是运行期唯一真源，
  镜像只服务水合。镜像写入按**尾随窗口（300ms）合并**，而不是每次按键同步序列化整张映射（那正是输入
  卡顿的来源），存储可用性只探测一次；`pagehide`/`beforeunload` 与每次读取前都会 flush 窗口内的待写
  映射，重载后仍能恢复最后一次按键。清空以"删除条目"表示，不会在下次水合时复活旧内容。
- 附件经 `POST /v1/attachments`（Base64 JSON）上传后以 id 列表随 `TurnRequest.attachment_ids` 提交；
  上传失败走命令错误提示，已传 id 可在发送前移除（服务端无删除路由，孤儿附件由运行时清理策略负责）。
- 附件可视化预览由 `AttachmentThumb`（缩略图）与 `AttachmentLightbox`（全屏查看器）统一提供，消息画布
  与输入框复用同一组件，不得各自实现第二套预览。字节经 `GET /v1/attachments/{id}/content` 的认证 fetch
  取回并转 `blob:` URL（`exportThread` 同款模式）——运行时所有路由在 Bearer
  Token 之后，`<img>` 的裸 URL 无法通过认证，且生产 CSP 允许 `blob:` 不允许跨源运行时 URL 进 `img-src`。
  请求在 effect 里发起（缩略图行会随每个流式 token 重渲染，从 render 里发请求会重复拉取并遗留 blob
  URL），api 层按附件 id 合并并发请求、引用计数，最后一个持有者释放时 `revokeObjectURL` 并清空缓存项；
  失败的加载不留在缓存里，下一个持有者会重试。
  图片渲染为可点击缩略图（cursor zoom-in），点击打开灯箱（scrim/×/Esc 关闭，z-index 在 toast 之下）；
  非图片与加载失败的记录回落为文件名 pill，不阻塞渲染。图片性判定在 `attachment-preview-model.ts`：
  画布按投递通道推断（只有图片形文件会走 `image`/`degraded`/`skipped`），输入框用 `File.type`，两者都
  缺时回落扩展名。降级/跳过/读取失败的投递记录外层加警示环（`--ark-warn-wash`），投递通道标签移入
  外层 title，不再内联展开。
- 消息画布用 `ThreadItem.attachments`（serde default，可为空）渲染用户消息下的附件预览：
  每个投递结果一枚缩略图或文件名 pill，`image`/`preview_text` 为中性样式，`degraded`/`skipped`/
  `unavailable` 加警示环并以投递通道 i18n 标签作 title 提示。字段由后端持久化，历史回放与 live 流
  渲染一致；运行时未发附件字段的旧 item 保持原样。
- 「技能」面板的消费面见上方"输入框「技能」面板"条目：线程级视图 + 全局回落，显式 `/id` 提及即激活
  是 arkd 的技能指定方式；不新增技能运行时字段。用户消息正文里的 `/id` 提及在渲染层识别
  （`skill-mention.ts`，仅当 token 与已加载技能 id 精确匹配时）并渲染成 `SkillChip`（当前实现：
  sparkles 图标 + 技能 name，无底色无边框，`--ark-skill` 色 600 字重，title 为 `/<id>`，name 缺失时
  回落 id；与输入框已选 chip 共用组件与 `.ark-skillchip` 样式），
  未知斜杠词（路径、URL）保持纯文本；识别只影响展示，复制按钮仍复制逐字原文。**UserBubble 必须从
  `StreamRow`/`TurnBlock` 拿到所属 threadId**（芯片依赖该线程的技能缓存），脱离流的独立渲染
  传 `null` 回落纯文本。输入框草稿侧，`DraftHighlight` 镜像层在 textarea 之下按同字体度量
  （`.ark-composer__editor-font`）重绘草稿：完整提及与光标下进行中 token 均渲染为轻量标记，
  镜像层 `pointer-events: none`、`aria-hidden="true"` 且文本透明，不影响输入/选择/IME/复制。
  `DraftHighlight` 以 `forwardRef` 暴露镜像节点；Composer 在 textarea 滚动、草稿提交与 resize 后同步
  `scrollTop`/`scrollLeft`，长草稿与自动增高不会让高亮层与输入视口错位。skill 提及的视觉语言
  对齐主流 agent 的 `@file`/`/command` 引用：紧凑圆角矩形 chip（4px 圆角、4px 左右内边距、
  1px 清晰细边、淡紫底），文字与正文同字号同字重。额外宽度来自 `padding`，由等量负 `margin`
  抵消，使 token 的 advance 严格等于逐字文本——后续字形不漂移（实测 0.03px），行首 chip
  左边界正好落在内容起点（0px，不裁切）；进行中 token 只保留细边、无底色，表达"未解析"。
  `box-decoration-break: clone` 让跨行 chip 每段都有完整边框。上述 `.ark-mention` 样式现仅用于
  输入框镜像层（用户手打的 `/id` 与进行中 token）；消息气泡改用 `SkillChip`。深浅主题由
  `--ark-skill` / `--ark-skill-soft` 切换。
- 用户可见文本通过 `web/src/shared/i18n/` 的消息键与中英文资源提供；新增 UI 不得硬编码文案。
  该目录已按域拆分为 `catalogs/*`（`common`、`errors`、`session`、`thread-list`、`workbench`、
  `session-canvas`、`settings-*`）：每个 catalog 输出一张
  `键 -> [zh-CN, en-US]` 表，`messages.ts` 只做聚合并导出 `translate` 与由它推导的 `MessageKey`，
  所以拼错的键是编译错误而不是静默英文回落。新文案加到对应域文件，不新建巨型 `messages.ts`。
- 非 React 代码（reducer、formatter、API 结果映射）不能调 `useI18n`，也不能直接写文案：
  `I18nProvider` 在语言变更时把当前 locale 发布到 `current.ts`，这些调用点用 `translateNow` 读取。
  组件仍用 context 的 `t`，以便语言切换时重渲染；`translateNow` 只是非 React 场景的回落。
- 错误文案由 `shared/api/error-describe.ts` 的 `describeError` 统一拼装：本地化的是错误 **code** 的短提示
  （`error.hint.<code>`），运行时返回的 `message` 保持原文，两者用 `common.hintSeparator` 连接。
  调用方不得自行拼 `提示：message` 或另建一份 code→文案表；未知 code 回退到 `HTTP <status>`。
- `catalog-completeness.test.ts` 是静态双语守卫：逐个键检查中英两列非空、英文列不含 CJK、英文列不是
  中文的逐字复制、同键占位符集合一致、`translate` 对每个键都非空，并校验主要前缀与每个错误 code 都有
  本地化提示。
- 语言、字号和主题是 renderer-only 偏好，默认 `zh-CN`/中号/跟随系统，保存于当前浏览器的 localStorage
  并即时更新根 `lang` 属性及字号、主题 token。字号档位通过根 `data-ark-font-size` 切换 `--ark-scale`
  （小/中/大 = 12/14/16px 正文）；组件 CSS 的字号一律引用 `styles/scale.css` 的七档之一
  （`--ark-fs-micro` 10 / `-meta` 11 / `-ui` 12 / `-body` 13 / `-read` 15 / `-title` 17 / `-display` 24），
  markdown 与 diff 表面内部的相对 `em` 除外。不得新增字面 px 字号，也不得新增 `calc(<N>px * var(--ark-scale))`
  档位——此前全仓散着 21 档字号（7.5px 的助手头像字标实际不可读），`css-type-scale` 门禁现在拦截复发。
  「外观与语言」卡片内含示例消息与代码块的即时预览；选择"跟随系统"时监听 `prefers-color-scheme` 的变化并即时
  重新解析浅/深色主题。它们不属于 Rust wire 契约或运行时配置，不能通过设置 API 写入。
- 外观偏好还包括**能量色**（`accent` 预设 id + `customAccent` 十六进制色）与**聊天背景**（`backdrop`：
  `none` / `skin` / `image`，外加 `dim` 遮罩强度与 `blur` 模糊）。背景图片由
  `shared/ui/backdrop-image.ts` 读取：长边缩到 1920px、转 JPEG，超过 `BACKDROP_IMAGE_MAX_CHARS`
  即拒绝，避免一张手机照片吃光 `localStorage` 配额；`normalizeUiPreferences` 拒绝非 `data:image/` 与超限
  图片，被拒时回落 `kind: 'none'` 而不是留下坏图层。写入失败（配额）时 provider 只丢弃图片、保留其余偏好。
  背景层由 `ChatBackdrop` 渲染在 `.ark-stream` 内（`isolation: isolate` + 子节点 `z-index: 1`），
  图片/遮罩/模糊以 `--ark-backdrop-*` 内联变量传入，颜色全部来自 `styles/backdrop.css`；四种内置皮肤
  由 accent 派生，因此换能量色时背景跟着重绘。

## 插件中心（当前实现）

设置侧栏和顶栏均能打开[插件中心](../requirements/plugin-center.md)。已安装应用时入口在「应用」
菜单里，没有应用时直接显示「插件中心」。发现和可更新页签共享 arkd 的目录快照，按名称、作者、
分类和标签筛选。已安装页签保留原有本机管理，仓库不可用时仍可操作。可更新、停用和兼容性由
服务端判定。打开应用还需核对实际插件贡献和可见页面目录。

`features/settings/api/plugin-center-api.ts` 只访问运行时鉴权端点。首次读取旧缓存时先展示结果，
再自动刷新一次。手动刷新失败保留原目录。详情、文档、PNG、ZIP 与预览均携带目录提交版本。
仓库 Markdown 使用独立的解析配置，禁用原始 HTML，按固定提交解析相对链接，仅允许 HTTPS
外链通过 `openExternal` 打开。只展示元数据列出的图标和截图，使用宿主鉴权读取的 PNG 数据，
文件与链接不包含运行时令牌。浏览器通过临时对象 URL 下载归档，桌面沿用目录选择和保存桥。

安装和更新前核对预览的插件 ID、提交、目标版本和 SHA-256。用户在宿主确认框中查看来源和权限，
新增权限与降级需分别勾选。确认只提交单次票据、操作类型与授权结果。操作结束后刷新本机报告、
能力目录与插件中心。详情或预览失败不触发安装。

## 插件应用页面（当前实现）

设置页只为已加载插件提供「打开」入口，取 `plugin.pages` 与可见应用目录的交集。安装和更新均可输入
本地目录，桌面还可调用目录选择器。安装遇到同 ID 冲突时保留路径并提示使用「升级」。
已停用插件也可更新，更新后保持停用。

更新时先请求 `upgrade/preview`。预览显示插件 ID、来源目录、当前和目标版本、权限增减、停用状态。
用户按服务端返回的升级、同版本重装或降级类型确认。新增权限与降级均需单独勾选。确认只提交本次
预览票据、操作类型和授权选择，取消时丢弃预览。过期、回滚、需恢复等错误给出相应提示。
检查新包时刷新能力目录，执行变更后无论成败都重新读取能力、插件和工具目录。

顶栏「应用」和命令面板从 `useCapabilities` 的同一份 `catalog.pages` 派生入口。可见应用需要
`/apps/` 前缀、相对路径的页面包和满足条件的 `required_caps`。英文用 `title_en`，缺少时回退
到 `title`。内置场景和面板继续走已有组件。设置页操作和窗口
重新获得焦点都会刷新目录。当前应用从目录消失后卸下页面并关闭会话。

`features/apps` 通过 typed client 打开 `/v1/runtime/apps/{page_id}`。宿主保留 `instance` 和
运行时鉴权信息，先从地址栏移除已保存的 `ark_token`，避免 `srcdoc` 的基地址包含令牌。
沙箱 iframe 仅授权 `allow-scripts`，主文档用 `frame-src 'none'` 阻止子页面自行导航。
浏览器加载本机 `public/ark-app-sdk.js`，随后将脚本来源收紧到沙箱内部生成的 blob。
  [Windows 桌面](ark-desktop.md)在文档创建时注入同一份引导脚本。宿主检测内置标记后不再发起脚本请求。
  SDK 只在无原生通道或已确认两个通道均被宿主锁定时启动。隔离失败、脚本异常、通信中断与超时
  分别显示本地化提示，不显示插件传入的任意错误文本。
禁止外部资源、直接联网、表单提交、Worker 与同源访问。宿主只给当前 iframe 的
`contentWindow` 传递一次 MessagePort。引导脚本只接收来自父窗口的初始化消息，页面请求
只通过该端口处理。脚本异常或引导超时仅终止当前页面。隔离不保证第三方脚本的 CPU 或内存消耗有界。

开发者把样式与经典脚本预打包到单个 HTML。页面标记挂载后脚本按顺序执行，可直接使用
`window.ark`，无需等待 `DOMContentLoaded`。不支持外部脚本和标签内联事件。SDK 提供
`locale`、`theme`、`agent.run`、`sources.read/inspect`、`sources.readUrl/inspectUrl/cancel`、
`storage.get/set`、`clipboard.writeText` 和 `files.export`。切换语言、明暗主题或应用时
重建页面。离开时关闭端口、中断请求并通知后端释放实例，迟到的打开响应同样释放。

任务授权前，消息桥检查序列化的 `input`。超出 4,096 个 UTF-16 代码单元或 8,192 个 UTF-8 字节时，
直接返回 `invalid` 和缩短输入的提示，不弹出授权框，也不发送请求。
校验通过后，宿主显示应用身份、动作、待发送的输入和外部服务提示，用户确认后才调用
`run`。任务按 SSE 快照报告进度，断线有限重连，用户可以在应用或宿主工具条取消。
读取来源引用只传后端签发的句柄，读取指定 HTTPS 地址需要单独确认。剪贴板写入和文件导出
均需用户确认，单次最多 2 MiB UTF-8 文本。桌面经原生目录选择器保存，宿主生成带随机标识的
安全文件名。浏览器使用下载。偏好按插件与页面隔离保存到本机，单页序列化后最多 65536 个
UTF-16 代码单元。卸载默认保留私有数据。用户在卸载弹窗中主动选择删除后才发送 `delete_data=true`。
只有服务端确认卸载成功才按 `ark.app.` 后的插件与页面二元组精确清除当前客户端中该插件的偏好，
包括旧版本已移除的页面。其他插件、其他浏览器和已导出文件不受影响。本地清理失败会单独提示。
每次本机操作前调用 `check` 验证实例，原生目录
选择返回后再次核实。收到 `app_inactive` 立即撤销页面并刷新目录。

## 插件绑定的 Code 工单（当前实现）

使用 [Code 会话](../requirements/plugin-code-session.md)的应用必须声明 `code.session`。
安装、更新及运行时权限列表都提示文件写入与测试命令风险。宿主通过
`POST /v1/runtime/apps/{page}/code` 发送 `CodeRunRequest`。隔离页面只能调用
`window.ark.code.list()`、`create({ticket, intake})`、`open(id)`、`pause(id)`。
消息桥只返回逐字段选择的 `CodeRunSummary`、摘要数组或取消时的空值。
页面不能传入工作区、命令、审批动作或反馈，也看不到线程 ID、文档、路径和原始错误。

创建与查看详情时隐藏 iframe。宿主显示来源插件和工单号，使用已有工作区列表、目录选择器与
路径校验接口，不切换全局工作区。测试命令由用户填写。用户明确同意后才创建会话，若实际工作区
路径与确认时不同则重新确认。运行中的详情每 2.5 秒拉取快照，手动操作使旧读取失效。
文档按纯文本展示，优先当前版规格、设计、任务报告或最终审查。历史版本可在下拉框查看。

批准、驳回和继续均由宿主提交当前修订号。批准设计前展示精确文件范围和用户指定的测试命令。
驳回或缺少上下文时必须补充说明。绑定变化时禁止沿用旧审批，需重新授权并从规格阶段开始。
若验证结果未知，已暂停或受阻且无需重新绑定的工单不提供普通继续操作。用户确认命令可能已执行、
重复执行可能产生副作用后，宿主才提交携带工单 ID 与修订号的 `retry_test`。修复预算用尽时只显示提示。
用户可暂停运行或跳转到服务端绑定的 Code 线程。离开应用时沿用页面的端口和请求回收机制。

## 桌面宿主边界

宿主在启动前判定 18891 上的运行时能否复用。若宿主报告版本或端口冲突，`App` 通过
`shared/desktop.ts` 读取冲突信息，仅显示中英文提示，不挂载工作台、发起业务请求或干预已有服务。
正常进入工作台后，状态栏仍显示实际运行时返回的版本。

`apps/ark-desktop` 是已实现的 Tauri 窗口和本地 `arkd` 生命周期宿主。它不会成为 web 的业务 API：生产构建
仅通过 `VITE_ARK_BASE_URL` 将既有 typed HTTP/SSE client 指向受限 loopback 运行时；开发仍使用 Vite proxy。
不得在 React 组件中引入 Tauri command、shell/plugin API 或 provider/Agent 分支。桌面壳的原生能力只经
`shared/desktop.ts` 的降级桥进入渲染层（当前：文件夹选择、保存文件、系统通知、普通话听写），组件直接 invoke
Tauri 命令属于检视阻断项；系统通知的发送时机与去重留在 web（`turn-end-toast.ts`），外壳只渲染文本。

独立 `plugin-code-ui` 尚未成为当前 workspace 模块。其未来迁移必须先建立需求设计，不能借桌面外壳绕过
`ark-ui` 注册总线。

## 定时任务管理

设置页「定时任务」section(需求见 [scheduled-tasks](../requirements/scheduled-tasks.md)):
只消费 `/v1/schedules` 的生成契约类型;节奏编辑、启停、删除、立即运行、最近结果展示与
"打开会话"跳转运行线程;全部文案走 i18n 消息键。客户端不做 next_run 计算,以后端返回为准。
表单的工作区不手填:复用 `POST /v1/workspace/pick` 弹出宿主文件夹选择,`POST /v1/workspace/validate`
归一化后写入草稿,取消与失败都保持原值;"清除"是回到全局默认的唯一入口。线程轨的「定时任务」
创建弹窗与设置页共用同一 `ScheduleForm`,头部提供"查看全部定时任务"链接,经
`setView('settings', section)` 一次性落到任务列表 section。

## 记忆与技能配置

设置页「记忆」section 消费 memory 路由的生成契约类型:列表、新增、编辑(text/tags/source)、删除与
存储诊断。运行时按预算把全部条目注入每回合,UI 不提供逐条启用开关——删除即停止注入
([memory-store](../requirements/memory-store.md));text 的 16KiB 上限在前端按 UTF-8 字节校验。
编辑时清空来源输入提交显式 `null`,这是 source 的唯一清空方式(键省略表示不修改,契约的双层
Option 语义);与 secret 类字段"空=保留"的约定相反,此处"空=清除"。

「Skills」设置只列运行时返回的扫描目录，保留总开关。桌面可选取文件夹，两端都可以手输路径。
添加或移除后立即提交配置并刷新目录。移除额外目录时删除原配置路径，移除自动发现的目录时记录
排除项。可单独重新添加或一次恢复默认目录。保存失败显示原因，保留已有列表。
该页面不显示单个技能详情。会话内的技能选择和线程额外目录保持原有逻辑。
