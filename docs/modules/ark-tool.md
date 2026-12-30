# ark-tool 模块设计

## 职责与边界

`ark-tool` 提供工具 schema、注册表、内置工具、输出截断与沙箱策略，并通过
`ark-ports::Tool` 对 agent 暴露统一执行面。

## 关键约束

- 参数先经 schema 解析为强类型，禁止在工具内重复手写字符串解析。
- catalog 的 canonical schema、版本与指纹在变更时计算一次；工具集变化必须显式失效前缀。
- `ToolRegistryPort::schemas()` 输出统一的 function 形状 `{name, description?, parameters}`：JSON Schema 本体放在 `parameters` 内，`description` 优先取工具的独立说明，缺省回退到参数 schema 顶层说明。版本与指纹覆盖完整 function 描述。openai_chat 适配器将其原样包在 `function` 键下，openai_responses 与 anthropic 各自读取 `name`/`description`/`parameters` 组装 wire 形状，任一适配器都不得假设 schema 裸露在顶层。
- 父子内置工具装配后封存。共享的动态组按来源整体替换，插件和外部服务不能互相覆盖，也不能覆盖内置工具。
  用途、名称或参数变化会更新版本。回合绑定同时捕获工具描述、并发声明和弱引用，调用前核验原适配器仍然有效。
  重新装载相同描述也会废弃旧绑定，旧回合不延长外部会话寿命。
- `SandboxDecision` 在派发前计算一次并写入 `ToolContext`，工具不得重新决策。
- 审批规则表（[需求设计](../requirements/approval-rules.md)）的匹配与裁决宿主是
  `policy/approvals.rs`（纯函数，唯一实现）：规则按顺序取首条命中，`pattern` 为空匹配一切、
  尾随 `*` 为前缀匹配、其余等值；`bash` 匹配 `command`，其余工具匹配按键序规范化的 JSON。
  `Verdict::Allow` 只能把 `NeedsApproval` 放宽为 `Unrestricted`，`Deny` 直接改判
  `SandboxDecision::Deny`，两者都不改变只读/写基线。`ApprovalPolicy` 是包装既有
  `BuiltinSandboxPolicy` 的策略实现，由组合根每回合用配置快照构造（规则属 Hot 配置）。
  runner 对 `Deny` 决策与 `NeedsApproval` 同点防御性拒绝，事件配对不受影响。
- `Strict` 与 `WorkspaceWrite` 的路径先经 `ark_common::path::normalize`，再按真实路径和工作区边界校验；必须拒绝 symlink/junction 逃逸。`Unattended` 派发不可变的 `Unrestricted` 决策，保留畸形路径校验但有意跳过该次调用的工作区包含性检查。
- 真实路径比较在两侧统一移除 Windows verbatim 前缀、规范分隔符并忽略大小写，因此 `\\?\` 根与普通 Windows 路径是同一工作区。
- 工具并发由 `ark-agent` 的 `ParallelPolicy` 统一规划，分类输入是工具自身的 `Tool::concurrency()`
  声明（`ark_ports::ToolConcurrency`），注册表在建表时缓存并在回合开始时向 agent 提供快照：
  `read`/`ls`/`find`/`grep`/`web_fetch`/`bash_output` 声明 `ReadOnly`；`bash`/`bash_session`/`bash_kill`/
  `delegate_task` 声明 `Isolated`（每次调用独占进程或独立回合，彼此无法破坏对方内存）；
  `write`/`edit` 与任何未声明工具为 `Exclusive`，逐调用独占一批。同资源的只读调用仍按资源串行；
  `bash_session` 在 agent 侧固定映射到 `shell_session` 资源，以串行保护共享 cwd，普通 `bash` 不互斥。
  声明只影响**能否并批**，不放宽沙箱权限——两个轴相互独立。所有输出走统一 UTF-8 安全截断。
- 声明必须让模型看得见，否则并发链路空转：`Tool::concurrency()` 只决定 harness 怎么分批，
  而批次形状完全取决于模型在同一条回复里发出几个调用。实测（本机 9 个会话、2528 个工具批）
  94% 的工具批只含 1 个调用，且单 `bash` 批里 87% 的命令用 `;`/`&&` 把多件事串成一条——
  模型自己把并行机会压成了串行流水线，harness 无批可并。因此每个内置 schema 的顶层
  `description` 必须与它的并发声明同口径。
- **`Isolated` 不等于数据安全，`bash` 不能整体承诺并行**：`ark_ports::ToolConcurrency::Isolated`
  的定义是"写共享状态，但每次调用独占进程"，注释明确写着 "the workspace itself is not isolated"。
  它保证两个 shell 不破坏彼此的**内存**，不保证不破坏同一棵**工作树**。而
  `ToolCallRequest::resource()` 对 `bash` 恒返回 `None`（只有 `bash_session` 有固定键
  `shell_session`），`ParallelPolicy::plan` 仅在 resource 非空且重复时 flush，因此**任意两条
  `bash` 都会被并批**，规划器无从发现写冲突。实测 102 个含 `bash` 的并发批里 22 个包含写类命令
  （`cat > file`、`node -e` 写文件、`git merge`）。所以 `bash` 的文案必须分读写两种情况：
  只读检查命令（grep/ls/cat/`git log`）可同轮发出，写工作区的命令必须单发；`bash` 的
  `description` 不得出现 "Parallel-safe"。
- 只有 `read`/`ls`/`find`/`grep`（`ReadOnly`）可以整体承诺 "Parallel-safe"：它们的读语义由
  工具实现保证，且带 `path` 资源键，同路径会被规划器串行。`write`/`edit` 是 `Exclusive`，
  描述只承诺"同一轮可发出、按提交顺序依次应用"。回归断言
  `schema::tests::descriptions_declare_the_concurrency_class_the_policy_applies`、
  `registry` 的 `schemas_use_the_uniform_function_shape` 与 arkd 的
  `system_prompt_limits_shell_concurrency_to_read_only_commands` 钉住这条对应关系。

- `edit` 的锚点匹配前把文件内容与 `old_string` 都归一到 LF，写入时再按文件原有行尾恢复
  （文件是 CRLF 就写回 CRLF，是 LF 就保持 LF）。模型按 `\n` 组织锚点，而 Windows 检出
  （`core.autocrlf=true`）的工作区是 CRLF，字节级精确匹配会让每一个多行锚点都失败：实测一天
  21 次 `edit` 仅因该原因报 `old_string not found`，模型只能改用显式 `\r` 重发。
- `write`/`edit` 的成功回执在字节数之外附一行级变更摘要（相对写入/替换前内容的行数差，
  `+N lines`/`-N lines`/`line count unchanged`，fresh write 无摘要）：模型上下文里已有全文，
  回执唯一能补充的信号是"这次操作改动了什么形状"——缺失时模型对自己刚撤销上一步毫无感知
  （实测同一 import 块改→撤销→再改→再撤销翻转 4 次）。
- `delegate_task` 只消费 `SubagentRunner` 端口，子任务工具集不含它。派发模式按优先级决定：模型显式
  `background` 参数优先；缺省时读取注入的 `SubagentPolicySource` 的 `default_background`（Hot，
  对应 `subagents.default_background`，默认开启=后台派发）；未注入策略源时保持前台默认。
  恢复（`resumeChildId`，优先级高于 `background`）始终走前台结果契约；两者均复用同一端口边界。
  恢复的 `prompt` 是给该子代理会话的**下一条消息**，追加在重放历史之后（子代理保留自己此前的回合与
  工具结果，见 [arkd](arkd.md) 子回合 seed）；它不替换原任务，也不重跑原任务。
  后台派发立即返回 child id，最终答案经完成通知回传；前台与工具恢复直接返回最终答案，不发布父 completion
  通知，避免同一结果再次触发自动汇总。派发回执与未知 id 错误都写明"等完成通知，不要轮询"；回执还必须写明
  **接收机制**（2026-11-27）：完成通知只唤醒**之后启动**的回合，飞行中的回合收不到——所以收到 child id 后
  必须结束回合，回合内就要结果则改用 `background: false` 前台派发。只写"答案会经通知到达"而不写这两条接收
  机制时，模型会在回合内空转等待（实测两次，跨会话复发：一次 `bash` sleep 90/240/300s 被 storm breaker
  抑制后，转用 `bash_output` 轮询已被逐出的 child id 三次；另一次 `bash` sleep 120/180/240s 等满约
  9 分钟），系统提示词（arkd 装配）与 storm breaker 的 bash 抑制文案与之呼应。
- **child run id 与 shell task id 是两个命名空间，不能混用**（当前实现）：`delegate_task` 后台派发
  返回的是子运行 id（UUID），只能等完成通知回传最终答案；`bash_output`/`bash_kill` 只接受
  `bash_session(run_in_background=true)` 在**本进程**内返回的 `task_N` 任务 id。两套 id 都会在工具
  目录层（`domain/schema.rs` 的 `bash_output`/`bash_kill`/`delegate_task` 参数说明、
  `domain/meta.rs` 的 `ToolMeta.description`）说明归属，运行时再各覆盖一次：后台派发成功回执明确
  写“不要传给 `bash_output`/`bash_kill`，等完成通知”，`bash_output`/`bash_kill` 的未知 id 错误明确
  写“只接受 shell task id，child run id 走完成通知”。这不是新功能，只防一类实测误用——模型把 child
  id 当 shell 任务 id 轮询，读到 `unknown task id` 后判定子代理失败并在主线程重复实现。
- `request_user_input` 是无法独立执行的门面工具：schema 为 `{"prompt": string, required}`，
  `execute` 返回结构化错误；生产执行路径永远不会走到它，因为 agent 在派发前拦截该调用并交给用户输入 gate。
- `web_fetch`（需求见 [web-fetch-tool](../requirements/web-fetch-tool.md)）只消费注入的
  `HttpCapability`，以 `ark.builtin.web` 身份走治理出口，自身不持有 HTTP client；SSRF 防线
  （拒绝解析到 loopback/私有/链路本地地址的目标）在工具层，HTTPS-only、超时与大小上限来自
  共享 `HttpPolicy`。父与子工具集都注册它；输出与 bash 同规按 64 KiB 截断，HTML 经内置
  无依赖文本提取，非 2xx/二进制/失败都以结构化工具输出返回，不使回合失败。所有用户可见失败
  （参数解析、invalid URL、HTTP/egress/network、SSRF、重定向预算、非 2xx、unsupported content/binary）
  统一经 `fetch_failure` 格式化并默认附恢复引导：重新推导 URL 或改用浏览器类 MCP 工具，不原样重试——
  实测 42 次（子代理 36 + 主线程 6）猜错 URL 的 404/SSRF 中零次尝试重新发现，裸状态码被模型读成网络故障。
- `web_fetch` **自己走 3xx 跳转**：向出口请求时始终带 `follow_redirects: Some(false)`，然后逐跳
  重新解析主机并重做 SSRF 校验（预算 5 跳，与 `HttpPolicy::max_redirects` 对齐）。出口自身的
  跳转只校验 scheme 与 allowlist，而本工具的 egress 身份是 `allow_all()`，交给它跟随会让
  `https://169.254.169.254/` 直达；把 3xx 原样返回又会让普通 `http`→`https`、尾斜杠跳转全部
  变成失败（实测一天 12 次 `web_fetch` 死在 `request returned status 301`，模型随后用整轮手工
  推导最终 URL）。3xx 缺可用 `Location` 时按终态渲染状态码，超过预算返回结构化错误。
- `bash` 在所有支持的平台执行 POSIX shell 命令：Unix 使用 `/bin/sh -c`，Windows 从 `PATH` 中的
  Git for Windows `cmd/git.exe` 反查同一安装目录下的 `bin/bash.exe` 并使用 `-c`。不得直接选择
  `bash.exe`，因为 `C:\Windows\System32\bash.exe` 是 WSL 启动器，既不能保证可用也不能执行
  Git Bash 命令。这样模型可在各平台使用相同的 `ls`、`grep` 等命令，Git Bash 的 UTF-8 输出也不会
  被 `cmd` 的本地代码页破坏。找不到 Git Bash 时返回明确的结构化工具错误。
- `bash` 与 `bash_session` 的子进程输出经 `exec::common::decode_shell_output` 解码，不用
  `String::from_utf8_lossy`。子进程输出是字节：中文 Windows 上 `cmd`、`mvn`、`python` 等按
  活动 ANSI 代码页（GBK/CP936）写字节，`from_utf8_lossy` 会把每行变成 U+FFFD，报错原文
  不可恢复——实测一天内 111 次失败 `bash` 中 19 次带替换字符，另有 99 次「成功」输出被静默
  弄乱。解码统一走 `ark_common::decode`（严格 UTF-8 → GB18030/Big5/Shift-JIS/EUC-KR →
  Latin-1），与文件读取共用一条编码策略。有界输出捕获额外保留 4 字节 lookahead，并从保留前缀
  初始化编码 rank，避免四字节 UTF-8/GB18030 字符跨截断边界时被误判为 Latin-1。
- `bash` 在 spawn 之前校验工作目录（`ensure_cwd`）：`current_dir` 指向不存在的路径时 `spawn`
  只返回裸 OS 错误（Windows 为 267「目录名称无效」），既不含路径也不含原因，实测三次调用仅
  得到该消息。校验只把「目录已消失」这一常见情形换成带路径的结构化错误，不替代 spawn 本身
  的失败路径。
- `bash` 执行的是一个进程树而不是一个进程。spawn 前用 `ark_common::process::isolate` 把 shell 设为
  进程组组长，spawn 后立即 `ProcessTree::adopt`；超时、回合取消（future 被 drop）都由该句柄发
  `killpg(SIGKILL)` 杀掉整组，`kill_on_drop(true)` 仅作为直接子进程的兜底保留。这样
  `sh -c 'server &'` 留下的后台进程不会继续持有继承来的 stdout/stderr 管道。成功回收后必须
  `disarm`：pid 可能被复用，不能再发组信号。输出收集与超时语义不变（仍是
  `timeout(wait_with_output)`，超时返回带 `timeout` detail 的结构化错误）。
- 持久 shell 会话（[需求设计](../requirements/shell-sessions.md)）由
  `exec/tools/shell_session.rs` 承载：`bash_session`（前台复用 `bash` 语义）。cwd 更新采用
  prepare/commit：只识别首行整行纯 `cd target`/`pushd target`，引号必须包住完整 token，禁止
  `cd "a"b`、额外 token 与 `&&`/`;` 复合形式；含未展开 `$` 的目标不追踪。单行纯 cd 保留原命令，
  从旧 cwd 执行一次并保留 pushd 输出；首行纯 cd 后还有命令时，从目标 cwd 执行剥离首行后的余下命令。
  prepare 不提交状态，前台命令成功后才 commit；后台在 spawn/register 成功后 commit。prepare 与
  commit 都 canonicalize 并用工作区真实路径 containment 拒绝 symlink/junction 逃逸，目标必须已存在
  且为目录。记住的 cwd 失效时回落工作区并修复会话状态。`run_in_background` 以 std Command 派生独立
  进程组并立即返回 task_id）、
  `bash_output`（按绝对逻辑字节 offset 增量返回输出与 running/finished 状态；环形缓冲丢弃前缀后仍以
  `base_offset + retained_len` 推进，不能把 offset 当当前 `VecDeque` 下标；跨读取的 UTF-8/GB18030
  尾字节由共享编码边界助手保留，完整后再解码）、`bash_kill`
  （组信号 + direct kill 兜底，幂等）。两者的 `task_id` 命名空间只有本 manager 的 `task_N`；未知 id
  的结构化错误同时说明两个 id 命名空间的归属与 child 结果的实际回传路径（见上一条 `delegate_task`
  条目）。`ShellSessionManager` 是进程内运行态（不入盘、不进
  契约）：环境变量**不**跨调用保持（Windows 无可移植 shell 协议，需求 §2 显式记录）；
  但 `env_clear()` 之后放行的白名单包含 `RUSTUP_HOME`/`CARGO_HOME`/`RUSTUP_TOOLCHAIN`：PATH 上的
  `cargo`/`rustc` 是 rustup 代理，按这些变量解析工具链，缺失时回落到 `%USERPROFILE%\.rustup`。
  真实工具链装在别处（本仓库 `verify.ps1` 自举的正是这种布局）时该回落是中断安装，shell 里每次
  `cargo` 都以 `missing manifest in toolchain 'stable-…'` 失败，而守护进程自己的 cargo 正常。三者
  都是路径而非凭据，不受 `SECRET_MARKERS` 约束；
  输出环形缓冲 64 KiB 超限丢最旧并打标记；任务数是 16 的硬上限，满额时先淘汰最旧已完成任务，
  若 16 个任务都仍在运行则新建后台任务返回结构化错误，绝不插入第 17 个。
  组合根以 `builtins_with_shell_session()` 装配父/子两个注册表（各自独立 manager 实例）。
- `find`/`grep` 的递归遍历跳过固定忽略名单（`target`、`node_modules`、`dist`、`.git`、`.tmp`、
  `.worktrees`，以及语言包缓存 `vendor`/`__pycache__`/`.venv`/`venv`、构建系统
  `build`/`out`/`.next`/`.nuxt`/`DerivedData`/`Pods`/`.gradle`、编辑器状态
  `.idea`/`.vscode`/`.cache`/`.sass-cache`，见 `exec::common::IGNORED_DIR_NAMES`）。名单在搜索根
  之下的每一层生效；把 `path` 显式指进被忽略目录仍会扫描（输出前缀相对该显式根）。该名单既是
  防噪（minified bundle 命中会灌爆上下文）也是防量：忽略前一次 grep 遍历约 41 万个文件（实测
  11.9 秒纯遍历），忽略后约 931 个（19 毫秒）。名单当前没有 `no_ignore` 类开关，`vendor`、
  `build`、`.vscode` 等同时是合法工程目录，被跳过是防量优先的已知取舍。
  `grep` 按解码后文本是否含 NUL 跳过二进制文件（与 `rg` 同启发式）：needle 命中对象码/镜像内
  原始字节是噪声而非代码事实；UTF-16LE 无 BOM 文本解码后带交替 NUL，同样按二进制跳过。
- `read`/`ls` 的同步文件访问经 `spawn_blocking` 离开 Tokio worker。
- `write`/`edit` 的取消边界是开始落盘（[取消保留需求](../requirements/parallel-tools-v2-streaming-settlement.md)）。
  `run_mutation` 用 `JoinSet` 托管阻塞池中的只读准备工作，包括读取原文、构造新内容和回执。
  工具 future 被丢弃时会撤销排队任务，已运行的准备工作即使完成也无权自行创建目录或写文件。
  准备完毕后通过 `yield_now` 留出取消点。工具恢复执行后重新校验路径，在同一次 poll 中完成落盘并
  返回结果。多线程 Tokio 使用 `block_in_place` 让出调度工作，单线程运行时同步完成这段写入。
  已开始的文件系统调用可能延长取消等待时间。
- `find`/`grep` 的同步目录扫描经 `tokio::task::spawn_blocking` 执行并受共享扫描预算约束
  （`exec::common::BlockingScan`，复用 bash 的 clamp 超时）。直接在 async 执行器里扫描曾把 tokio
  worker 阻塞十余分钟，回合取消信号无法被 poll，"停止"按钮杀不掉 grep；扫描函数在目录与文件粒度
  检查 `ScanDeadline::is_expired`，超时返回带预算毫秒数的结构化错误。外层 timeout 只停止等待，
  不能取消阻塞闭包；`grep` 因此只读取大小受限的普通文件，并在 Windows 于任何元数据查询前拒绝
  命名管道保留路径（包括显式搜索根），避免阻塞线程泄漏。
- `grep` 是无正则引擎的纯子串扫描。pattern 含正则元字符（`. * + ? ( ) [ ] { } | ^ $ \`）且
  未显式 `literal: true` 时返回结构化错误，错误里同时点明该显式开关与 `bash` 的 `grep -E`，
  不再静默按字面量匹配——那会产出"no matches"假阴性（实测一次 686 秒扫描换来错误结论）。
  显式 `literal: true` 的调用一律按字面量执行：忽略该标志曾让一天内 76 次 `grep` 被拒，
  其中 22 次调用方已经明确要求精确匹配。模型只能从 schema 得知该工具的语义，因此
  `pattern` 的描述不得宣称支持"正则表达式"：此前它写着 "Text or regular expression to
  search"，模型据此发出正则 pattern 又被同一个 refusal 挡回，实测一次会话付出 5 次失败
  `grep`（同一 refusal 重复 3 次）。schema 改为明说纯文本并指向 `literal`，
  `literal` 的描述保留"regex metacharacters"字样，让逃逸开关与 pattern 相邻可见。
  命中的单行按匹配位置截断到 400 字符（固定前缀会把
  匹配本身截掉），防止单行 minified 文件绕过行数上限灌爆模型上下文（实测一次拉入 254k 字符）。
  全局匹配预算在遍历与文件入口同时检查；达到预算后仍补齐当前文件的上下文，但不再打开后续文件，
  已有结果可在扫描超时前正常返回。
- 两个 walker 的包含性锚点（`real_root`）在 `run`/`run_find` 里 canonicalize 一次后传参下传，
  不再每层递归重复解析根；目录身份仍按目录粒度 canonicalize 去重（防符号链接循环 T-02）。
  Unix 上逐条目的包含性复查只对目录执行（两个 walker 共用 `common::entry_inside_root`）：
  walker 从不跟随符号链接、`file_type()` 取自 read_dir 的 dirent 而非 stat，文件的父目录已被
  验证在根内，文件条目因此不可能在根外——若后续把 `kind.is_dir()` 改写为 `path.is_dir()`
  （stat 语义）该前提即失效，这个依赖要随代码一起读。
  Windows 保留逐条目 canonicalize + `starts_with`：junction 的 reparse tag 不带 name-surrogate
  位，`FileType::is_symlink` 对其返回 false，这条检查是 junction 逃逸的唯一防线，不可省略。
- `ignore_case` 的截断偏移锚在**原行**上：大小写折叠分两级，needle 为纯 ASCII 时用逐字节 ASCII
  折叠（不改变字节长度与 char 边界，折叠文本上找到的字节偏移可直接映射回原行）；needle 含非
  ASCII 时先 ASCII 折叠判否，未命中再走完整 `to_lowercase`，且其 char 偏移经
  `original_char_offset` 逐字符回映射到原行——完整折叠可能扩张 char 数（İ U+0130 → i + 组合点），
  在折叠文本上数偏移会把 `cut_line` 的窗口中心推离匹配、把 needle 整个截掉（回归测试以 300 个
  İ 锁定该行为）。匹配判定走 `contains`（needle ≤32 字节时是 `simd_contains`，比 `find` 的
  TwoWay 快约 5 倍）；>32 字节 TwoWay 下两者同速，改为在**折叠后**的文本上单次 `find` 同时判定
  与定位（在原始行上 find 会跳过折叠，把所有异大小写行误判为不匹配，P0 级回归靠
  "长 needle + 异大小写"回归钉住）。只有命中的行才再付一次定位扫描。
  判定的两级折叠必须是普通"或"：ASCII 折叠命中即为命中，只有它未命中的行才做完整折叠——取反
  曾让所有不匹配行都变成命中（P0 级回归，现有测试当时全绿，靠"非 ASCII needle + 不命中行"
  回归锁住）。ASCII-only 折叠的已知取舍**仅适用于 ≤32 字节路径**：经非 ASCII 字符折叠*变成*
  ASCII 的匹配不再命中（K U+212A → k、İ → i），旧的全折叠行为能找到它们，但搜 `i` 时也会把
  整段土耳其语文本判成命中；该取舍有回归钉住，改动须是显式决定。>32 字节路径走完整
  `to_lowercase`，不受此取舍约束（长 needle 能命中 U+212A），因此"同一个 `k` 能否命中
  Kelvin 符号"取决于 needle 长度是否超过 32 字节——这是有意的边界，不是漂移。

## 插件任务只读搜索（当前实现）

`PluginWebSearch` 仅在获准的短期任务内暴露为 `web_search`，不进入普通父子回合的工具表。
只接受 `{query: string}`，检索词最长 256 个字符。检查对 `web_search` 和专用 MCP 工具的拒绝规则。

- 手工配置并启用服务 `web-search`，仅放行 `allow_tools=["web_search"]`，可指定受信任的只读
  搜索服务。其输入为上述对象，输出为 JSON 数组或含 `results` 数组的对象，每项包含 `url`
  和可选 `title`。配置或服务出错不转交第三方。
- 未登记时，检索词先送往 DuckDuckGo 的 HTML 搜索，未得到可用结果再查询 Bing RSS。请求经
  `ark.builtin.web` 的 HTTP 能力和公网 DNS 校验，仅固定 HTTPS 端点，禁止跟随重定向。单端点
  最长等待 10 秒。页面格式、访问限制和搜索收录范围会影响结果。
- 只解析不超过 512 KiB 的结果，单次保留至多 12 个去重的 HTTPS 域名链接和精简标题。
  排除查询串、凭据、非常规端口和疑似密钥路径，不传递页面正文。此步骤不访问结果链接，
  不能认定链接已获下载权限或内容有效。下载必须另行校验来源、解析地址及每次跳转。

## 工具输出重取

见 [token 消耗优化需求](../requirements/token-optimization.md)。`read_tool_output` 按持久化
`ToolCall.item_id` 与 UTF-8 字节范围读取已有 output：`offset_bytes` 默认 0，`max_bytes` 默认 8,192、
硬上限 32,768，结束位置回退到字符边界；返回 `next_offset` 与 `truncated` 以支持分页。线程归属来自
`ToolContext`，不接受模型传入 thread id；跨线程、未知 id、非终态、非字符边界与放不下首个字符的
`range_too_small` 都显式拒绝。schema 与参数校验在本模块，读取经 `ark-ports::ToolOutputReader` 注入，
父与子工具集都注册；`ToolMeta` 基线为 `ReadOnly`。

## 验证

内置工具覆盖权限拒绝、工作区越界、链接逃逸、截断、多字节文本、并发同路径写入和批准后执行。

`bash` 另有 Unix 进程树回归：命令派生孙进程（`sleep 30 & echo $! > …; wait`）并记录其 pid，超时后
孙进程必须退出；外层 `tokio::time::timeout` 取消调用时同样必须退出。Windows 的 `taskkill /T /F`
分支只有编译覆盖，需在 Windows 上单独验证。

`find`/`grep` 另有：忽略名单回归（两个工具的测试都迭代 `IGNORED_DIR_NAMES` 常量本身，新名字
不落测试即编译失败、显式 `path` 指进被忽略目录仍可搜）、NUL 二进制跳过（同文件树里文本命中
保留、NUL 文件不出现）、非 ASCII needle 不误报不命中行（P0-1 回归）、正则元字符
pattern 拒绝（含交替 `|` 场景）、`literal: true` 时含元字符的 pattern 按字面量搜出结果、拒绝消息点明
该开关、单行 bundle 命中按匹配位置截断（输出长度有界且仍含 needle）。`ignore_case` 另有：ASCII
快路径保持大小写变体全命中、折叠扩张 char 时截断窗口仍以匹配为中心（旧实现会在该场景把 needle
截掉，回归测试以 300 个 İ 触发）、ASCII 折叠漏过 K/İ 展开字符的取舍被钉住。Windows 命名管道回归同时
证明预算耗尽后不连接后续文件且保留当前文件上下文、非普通文件在元数据查询前被跳过，以及显式
管道搜索根不会触发顶层元数据查询。
`grep` 的 blocking 执行正确性由并发测试与 `bash` 树回归共同覆盖；扫描超时路径依赖
`BlockingScan` 的共享预算，与 bash 超时同一 `clamp_timeout` 常量，不单测墙钟。

`bash` 另有：工作目录不存在时错误必须含该路径（不再只是裸 OS 267）、CP936 字节经
`decode_shell_output` 解码为原文且不含替换字符；输出截断另有四字节 UTF-8/GB18030 边界与
保留前缀编码 rank 回归。持久 shell 另有 prepare/commit 回归：单行 cd 不双重切换、多行首行
cd 只执行余下命令、失败前台命令不提交、引号拼接与复合命令不追踪、symlink 逃逸不提交、
pushd 输出保留、后台注册后提交且不双重 cd。

`web_fetch` 另有跳转回归（假出口，无网络）：301 后跟随并再次请求新 URL、302 指向私有地址时第二跳
被拒且从未发起请求、超过 5 跳预算返回结构化错误、3xx 缺 `Location` 时渲染该状态码。

id 命名空间的文案回归：后台派发回执必须同时含 child id、`not a shell task id`、
`do not pass it to bash_output`、`completion notice` 与 `bash_session(run_in_background=true)`，
且 `detail` 仍保持 `child=… status=queued` 契约；`bash_output`/`bash_kill` 的未知 id 错误必须含
`delegate_task`、`completion notice`（`bash_output`）；`domain::schema` 的
`bash_output`/`bash_kill` 参数说明与 `delegate_task` 的 `background` 说明必须点名另一套 id。

`edit` 另有行尾回归：LF 锚点匹配 CRLF 文件、CRLF 文件编辑后仍是 CRLF、LF 文件编辑后仍是 LF、
原生 CRLF 锚点同样匹配（不会被算成第二个 needle）。

`write`/`edit` 取消回归覆盖唯一阻塞线程被占用时取消真实工具调用，释放线程并排空队列后
检查新目录未创建、已有文件未变。另通过同步信号分别在准备中和落盘中取消，验证前者放弃写入、
后者等到实际结果。

## Code 工单（当前实现）

命令与 shell 会话从 `ark_common::process::default_shell_env` 读取基础环境。工具自己的上下文过滤仍在
本模块。独立 Code 工单的验证使用同一基础环境，不接收插件传入的环境变量。
