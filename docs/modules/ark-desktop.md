# ark-desktop 桌面外壳设计

## 职责与边界

`apps/ark-desktop/src-tauri` 是 ark 的本地桌面宿主。它只创建原生窗口、启动和回收本地 `arkd`，并将已构建的
`web/` 作为 WebView 渲染内容。它不依赖任何 `ark-*` crate，不能承载 Agent 决策、provider、插件、MCP、存储或
HTTP 业务规则。

`arkd` 仍是唯一组合根，`web` 仍是唯一 Code 渲染层；两者继续以 HTTP/SSE 通信。Tauri 不是 ark 插件容器，
不得将 Tauri plugin 的生命周期、权限或 API 混入 `ark-plugin` 的能力总线。

Tauri 2.12 及其 shell plugin 的最低 Rust 版本为 1.90，因此 `ark-desktop` 单独声明该 MSRV；核心 workspace
其余 crate 维持既有 1.75 基线，不因桌面壳被整体抬升。

## 运行模式

- 开发：根目录 `npm run dev` 调用 `apps/ark-desktop` 的 `tauri dev`；Tauri 启动既有 Vite 服务（以
  `ARK_RUNTIME_PORT=18891` 重定向 proxy），并从仓库根启动
  `cargo run -p arkd -- serve --port 18891 --data-dir ~/.arkd/data --workspace ~/.arkd/workspace`。
  外壳不安装 logger，`arkd` 子进程的 stdout/stderr 与就绪失败原因直接写到 debug 控制台（即 `tauri dev`
  所在终端）：`cargo run` 编译失败、构建目录锁等待或冷编译超出就绪预算（默认 120s，可用
  `ARK_DESKTOP_READY_TIMEOUT_SECS` 调整）都在那里可见，不再静默。
  Windows 下 supervisor 用当前 Node 直接执行 `@tauri-apps/cli/tauri.js`；npm 生成的无扩展名 `#!/bin/sh`
  shim 无法由 `CreateProcess` 启动，直接用 `spawn` 会报 `ENOENT`。Unix 继续走 `.bin/tauri`，两种路径
  启动的都是同一个 `tauri dev` 进程树，退出回收语义不变。
- 发布：根目录 `npm run build` 转入桌面的 `scripts/release.mjs`。脚本以根 `package.json` 版本为准，
  在 Tauri 读取配置前同步桌面和 Web 的 npm 清单与锁文件以及 `tauri.conf.json`。
  Cargo 包版本独立维护，单独升级产品版本不修改 `Cargo.toml` 或 `Cargo.lock`。通过 `cargo metadata` 确认
  `target_directory` 后为 Tauri 和 sidecar 传入同一绝对 `CARGO_TARGET_DIR`。
  打包前编译 `arkd`，从 Cargo 的 `compiler-artifact.executable` 读取实际文件路径，
  按当前 Rust target triple 复制为 Tauri `externalBin`。仅 `tauri.release.conf.json`
  声明这个发布产物，开发和普通 `cargo check` 不依赖它。外壳从 sidecar 启动它。
  发布构建将 `VITE_ARK_BASE_URL` 固定为受限的 loopback 地址，不能把生产 API 请求误发给 WebView 自身。
- 产品版本（当前实现）：桌面和 `arkd` 各自的 `build.rs` 通过共享的 `scripts/product_version.rs`
  读取根 `package.json`，将 `ARK_PRODUCT_VERSION` 仅传给本应用。桌面入口把版本写入
  Tauri 上下文，宿主库通过 `AppHandle` 读取该值进行 `/health` 兼容性检查和冲突提示。
  即使开发时未同步发布配置，两个应用也能使用同一版本。Windows 文件版本随 Tauri 发布配置同步。
  构建缓存仍按 Cargo 包版本、源码、依赖和编译选项判断。
- Windows 增量构建（当前实现）：默认发布命令先执行 `tauri build --no-bundle`。构建钩子并行运行
  `arkd` 编译、TypeScript 增量类型检查和 Vite 生产构建，等三项都成功后再编译桌面程序。
  Vite 每次写入与 `web/dist` 同级的临时目录，保持 source map 相对路径正确。文件名与字节均相同时
  保留原目录及时间戳，避免触发 Rust 资源重编。有变化时替换整份产物，移除旧哈希文件。
  `main.rs` 仅生成包含 Web 资源的 Tauri 上下文并传给同包库的 `run` 函数。
  `host.rs` 负责插件、命令、窗口生命周期和运行时管理，前端变化可以复用这部分编译产物。
  发布命令通过 `scripts/release-profile.toml` 只给 `ark-desktop`、`ark-server` 和 `arkd`
  启用增量缓存，沿用 release 优化级别与 16 个代码生成单元。
- Windows 封装（当前实现）：桌面编译完成后执行 `tauri bundle`，此时才加载
  `tauri.release.conf.json` 的 `externalBin` 和升级钩子。这样更新后端不会使宿主依赖
  `arkd.exe` 的修改时间。NSIS 使用 zlib，缩短压缩时间，安装包体积会增加。
  显式目标架构、包类型和 CI 等通用参数传给两步。其他平台、调试、自定义配置、仅构建或
  自定义 Cargo 参数沿用原来的单次 Tauri 构建入口。
- Windows 归档：对比构建前后的 `release/bundle/nsis`，兼容带目标三元组的子目录。
  CLI 成功后把唯一匹配版本号的新包复制到根 `releases/` 下的临时文件，
  核对 Windows `ProductVersion` 后再重命名到正式文件名。
  旧归档不会因构建失败而丢失。详见[桌面交付需求](../requirements/desktop-shell.md)。
- 复用：如果 `127.0.0.1:18891` 已有监听，外壳解析完整且有大小上限的 `/health` 响应。
  只有状态正常、含运行时长且与桌面版本一致的 arkd 才复用。初次探测和启动等待共用判定。
  遇到异版或未知服务时，外壳在页面初始化前提供冲突信息，页面只显示本地化提示，不启动工作台请求。
  开发脚本退出时只按端口清理 Vite，不按端口清理 arkd。外壳以子进程输出的监听成功消息确认端口归属。
  仅在确认自有子进程已监听且仍存活时请求优雅停机，超时后通过进程组或 Job Object 回收。

Windows 发布构建必须使用 GUI 子系统（`main.rs` 的 `windows_subsystem = "windows"`）：控制台子系统会额外显示
一个黑色控制台窗口，用户关闭该窗口会向挂在其上的进程发送关闭信号，导致桌面壳和 sidecar 一起退出。Debug
构建保留控制台供 `tauri dev` 查看日志。`arkd` 作为 CLI 仍是控制台程序，但桌面壳通过 Tauri shell plugin
启动它时已带 `CREATE_NO_WINDOW`，不会单独弹窗。

Windows 下 Tauri 默认只给二进制目标链接应用资源。库单元测试也依赖 Common Controls v6 的
`TaskDialogIndirect`，因此测试程序单独链接 Tauri 生成的同一份资源，避免 Windows 在测试启动前报
`STATUS_ENTRYPOINT_NOT_FOUND`。正式二进制仍由 Tauri 链接一次资源。

### 安装与升级

检测到旧版 NSIS 安装时，交互式升级页将 `Do not uninstall` 放在第一行，首次进入时默认选中并聚焦。
这样默认走原地覆盖，避免先卸载后安装失败。用户仍可手动选择第二行的 `Uninstall before installing`，
返回本页时保留上次选择。同版本维护、降级、WiX 迁移及非交互安装沿用 Tauri 的分支。

Tauri 2.12 未提供升级页专用钩子。`installer-hooks.nsh` 只在 `PageReinstall` 显示控件前的
`NSD_SetFocus` 调用中调整普通升级页。Tauri 在点击和离页时均检查 `$R2` 是否选中来判断卸载意图，
因此交换文案的同时交换按钮句柄，保持 `$R2` 对应卸载。升级 Tauri 时需复核生成模板的
`PageReinstall`、`PageReinstallUpdateSelection` 和 `PageLeaveReinstall`，并验证两种选择的实际分支。

覆盖失败的真实原因是 `arkd` 作为独立 sidecar 会活过桌面壳（外壳被强关，或外壳只复用了外部启动的运行时），
持续持有自身 exe 的文件句柄，`File` 因此报 `Error opening file for writing`。Tauri 默认模板的
`CheckIfAppIsRunning` 只检查主程序，卸载脚本同样不管 sidecar，所以"先卸载再装"并不能绕过该占用。

`src-tauri/nsis/installer-hooks.nsh`（由 `tauri.release.conf.json` 的 `bundle.windows.nsis.installerHooks`
指向）在安装、卸载前只结束可执行路径精确等于 `$INSTDIR\arkd.exe` 的进程，并留出句柄释放时间；其他目录的
`arkd.exe` 不受影响。hook 先调用 `InitPluginsDir` 初始化并创建 `$PLUGINSDIR`，再写临时 PowerShell 脚本，以
`-File` 加两个独立路径参数调用 Windows PowerShell：脚本按 `Process.Path` 精确筛选，未匹配时返回 0；
脚本创建/写入失败会打印警告，PowerShell 非零退出码会打印包含该退出码的警告，安装流程不把失败伪装成
成功。安装前把主程序、`arkd` 和 `WebView2Loader.dll` 备份到
`$INSTDIR\.ark-upgrade-backup`，`NSIS_HOOK_POSTINSTALL` 成功后删除，
`.onInstFailed` 在安装中止或写入失败时把备份复制回原位。用户数据在 `~/.arkd`，不属于安装目录，升级和
卸载都不触碰。

`arkd` 被强杀会中断正在进行的回合；安装器一律先关主程序再动文件，属于安装场景可接受的代价。hook 文件
在 Tauri 模板的 `installer_hooks` 位置 include（早于产品名 define），因此只能使用 `MAINBINARYNAME` 这类
宏内展开的变量，不得改成顶层直接引用的具体产品值。

### 托管运行时停机

`ManagedRuntime` 持有 `CommandChild` 及与监听任务共享的 `bound`、`exited` 标志。退出时若 leader 未确认监听或已退出，
不发送请求、不等待；否则用标准库 `TcpStream` 向 `127.0.0.1:18891` 同步发送
`POST /v1/shutdown`（`Content-Length: 0`），每 100 ms 检查退出标志，最多等待 12 秒，为服务端 10 秒 drain
留出进程收尾余量。leader 已退出、等待中退出或超时后，都显式调用一次 `CommandChild::kill()` 回收该 child
的进程组/Job Object：leader 退出不代表组已空，提前 drop 会关闭 Windows Job Object 而遗留工具后代。正常退出
不会等满超时；只有仍存活的 leader 超时后才连同其组强杀。两种启动路径都设置 `set_process_group(true)` 与
`kill_on_drop(false)`，把回收时机集中到显式停机路径，避免 Drop 顺序造成隐式终止。
同步停机逻辑通过注入退出查询、请求、kill 和 sleep 测试，不依赖真实桌面进程；health probe 的响应判定与读取
超时保持独立，不因停机请求改变。

桌面仅在端口上与 CLI/纯 Web 默认值隔离：CLI 和直接运行 `web/npm run dev` 使用 18890，桌面使用 18891；
两种构建都把 `~/.arkd/data` 和 `~/.arkd/workspace` 显式传给 arkd，不再使用 Tauri `app_data_dir`、
Documents 或仓库根。已有 18891 监听必须通过健康检查才会复用，从而避免两个 arkd 并发写同一会话目录。

## 安全边界

打包后的 WebView 与 loopback `arkd` 不同源。`ark-server` 仅为 Tauri 的确定 origin
`http://tauri.localhost`（Windows）和 `tauri://localhost`（macOS/Linux）发送 CORS 响应，绝不使用 `*`；Vite
开发仍经同源 proxy。Tauri CSP 也只允许连接 `http://127.0.0.1:18891`。

外壳不向 JavaScript 暴露 shell 命令。它只从 Rust 调用 Tauri 的 shell plugin 启动固定的 `arkd` 命令，因此
Web UI 不能借桌面能力执行任意程序。唯一向渲染器暴露的进程能力是 `open_external`（见下）：它只接收一个
URL，校验 scheme 后经 `tauri-plugin-opener` 交系统默认处理器，不执行程序、不接受 shell 参数；严格 Clippy
门禁要求外部链接不得再使用已弃用的 `Shell::open`。

### 外部链接与导航守卫

渲染层是单页应用（`useViewStore` 切 scene，没有 URL 路由），窗口标题固定、没有地址栏或后退按钮，
**主窗口是唯一能回到工作区的表面**。因此主窗口只允许加载应用自身文档：

- 打包态：`tauri://localhost`（macOS/Linux）与 `http(s)://tauri.localhost`（Windows）；
- 开发态：`build.devUrl` 声明的 origin（`app.config()` 读取，不在 Rust 里硬编码 Vite 端口）。

`create_main_window` 的 `on_navigation` 拒绝其余顶层导航，`on_new_window` 拒绝 `window.open`/`target=_blank`
（否则会得到第二个没有 capability、也回不到应用的 webview），两者都先经 `open_in_browser` 把目标交给系统
默认浏览器再返回拒绝。对外抛出的目标同样只放行 http(s)：`javascript:`/`file:`/`data:` 既不加载也不外抛。
拒绝是终态，窗口停在原页面，不会出现白屏或半加载。

`open_external(url)` 是渲染器侧唯一入口：助手正文里的链接经 `shared/desktop.ts#openExternal` 调用它。
scheme 策略的宿主在 Rust（渲染层不可信：`<a href>` 来自模型正文），`javascript:` 等一律返回错误而不是
交给 OS 处理器。纯浏览器运行没有这个命令，`openExternal` 回落到新标签页；该回落只存在于无壳环境。

### 原生文件夹选择

桌面壳的 `pick_folder` 由 Tauri 命令注入调用窗口（`tauri::Window`），并在创建 `FileDialogBuilder` 时调用
`set_parent(&window)`。Windows 上未绑定 owner 的模态对话框会被当作独立顶层窗口，可能不随主窗口置前、
只显示在任务栏，直到用户手动点击；显式 parent 使对话框直接归属当前窗口。web 通过
`shared/desktop.ts#pickFolder()` 调用该命令，无需传参。

### 窗口拖放

`create_main_window` 显式调用 `WebviewWindowBuilder::disable_drag_drop_handler()`。Tauri 默认在原生层
接管 WebView2 的拖放处理以产生 `DragDropEvent`，Windows 上这会替换 WebView2 的 HTML5 拖放处理器，导致
页面（composer 的文件拖放附件）收不到任何 drop 事件。壳内没有任何 `DragDropEvent` 消费者，禁用后拖放
完全交还页面，桌面与纯 Web 行为一致。

### 系统通知

外壳注册 `tauri-plugin-notification` 并暴露唯一的 `notify_session_event(title, body)` 命令：渲染器
传入**纯展示文本**（标题 + 正文），外壳经插件投递 Windows toast / macOS 横幅；点击通知不做任何路由，
因此不建模任何 IPC 载荷或动作。投递失败（系统关闭通知、无通知后端）返回 `false` 而不是报错——丢失
一条通知绝不能破坏触发它的回合终态流程。是否发送（窗口失焦才发）、去重和文案全部由渲染层
（`turn-end-toast.ts`）决定；外壳不知道"会话"概念，只渲染给定文本。

### 桌面听写与自定义转写（当前实现）

- 外壳注册 `dictation_supported()`、`dictation_start(sessionId)`、`dictation_progress(sessionId)`
  和 `dictation_stop(sessionId, cancel)`。能力查询只判断平台，不请求权限。每个进程同一时刻
  只运行一次听写，阻塞的原生识别在工作线程执行。开始请求返回最终文本或错误码。
  停止请求只更新对应任务的信号。取消优先于结束，页面重新加载和退出时取消采集。
- 语音供应商和默认模型由运行时的供应商管理接口维护，桌面不再提供单独的读写设置命令。
  听写时宿主通过固定回环端口的受保护接口 `GET /v1/runtime/speech-provider` 解析实际服务，
  使用当前运行时令牌。服务地址、语音模型和密钥由供应商存储解析，宿主不直接读写配置文件。
- 启动听写时读取一次语音配置，本次采集沿用该快照。未配置时使用系统识别，旧运行时缺少该
  路由时保留原听写。权限或配置错误向用户报告，不静默改用其他服务。
- 系统模式下 Windows 使用进程内 SAPI，限定 Microsoft 简体中文识别器（语言标识 `804`）与默认录音设备。
  识别器、音频和事件引用在同一 COM 线程释放。macOS 使用 AVAudioEngine 与 Apple Speech，
  首次使用时申请语音识别和麦克风权限。仅在支持设备端普通话且请求强制设备端识别时启动。
  `Info.plist` 提供用途说明，`tauri.macos.conf.json` 为 Mac 应用指定录音授权和最低系统版本 10.15。
- 自定义模式使用 CPAL 采集默认设备的单声道 PCM16 WAV，采样率沿用设备。音频仅暂存在有界
  内存中。停录后释放设备，单句听写和持续会话共用转写客户端。
- 采用供应商端已解析的 `protocol`。旧服务缺字段时保持 `audio_transcriptions`，
  以 multipart 上传 `file`、`model`，读取响应 `text`。`chat_audio_url` 与 `chat_input_audio` 走
  `/chat/completions`，分别使用内联 WAV 数据 URL 或标准 `input_audio` 块。前者关闭深度思考。
  两种 Chat 请求都要求逐字保留录音中的问题和指令。只接受正常结束、正文仅含字符串字段
  `transcript` 的 JSON 对象。普通对话回答、工具调用、拒绝、截断和混入思考标记的输出不得写入草稿或自动发送。
- 宿主仅接受明确授权的单个 `api-key` 或 `x-api-key` 自定义认证头，否则有密钥时
  沿用 Bearer。内容类型由传输协议设置。未知协议、端点冲突和不安全的认证设置在采集前拒绝。
  转写客户端不传运行时令牌，禁用重定向和重试，响应上限 256 KiB，等待上限 60 秒。
  录音时取消不上传，上传后取消只能中止后续等待。
- 仅当前听写标识能读取内存中的进度快照。开始采集前、取消和释放后返回空值。快照包含
  `phase`（听写或收尾）、`elapsedMs`（从实际采集起算）、`level`（0 到 100）及 `preview`
  （可被后续识别修正的文字），`service` 表明是否为自定义转写。自定义转写仅显示音量、
  计时与音频发送提示。只允许启动请求返回的最终结果写入草稿。
- 系统模式下 Windows 订阅 SAPI 音量事件，必要时查询设备电平。已确认短语和可替换的末尾假设分开维护，
  拒识时清除临时部分。macOS 从已有采集缓冲区取样计算音量，工作线程读取最新值和临时文字。
  两端都复用当前输入设备，不启动第二次采集。
- 自动结束由宿主计时，不依赖渲染器刷新。识别到语音后，后续语音活动或有声输入会刷新计时，
  安静约 2 秒后走和手动停止相同的收尾流程。收尾期间时长冻结，电平归零，仍可取消。
  单次采集上限 60 秒。开头 10 秒未检测到语音则结束，系统模式停止后等待最终结果最多 3 秒。
  取消时丢弃文本。ark 不保存音频文件，也不将音频传给渲染器或 arkd。系统模式不上传音频。
  缺语言包、无权限或设备不可用时，渲染器将错误码映射为中英文提示。

## 图标资产

`src-tauri/icons/` 下的全部图标由 `npm run icons`（即 `tauri icon src-tauri/icons/ark.svg`）从唯一源
`ark.svg` 生成，生成物整体入库、不走 ignore：它们是构建的必需输入，`tauri-codegen` 在非 Windows
target 会按 `bundle.icon` 找第一个 `.png` 条目（找不到就回退硬编码 `icons/icon.png` 并直接 panic）。
禁止手工编辑或单独替换某个生成图标；换图标时改 `ark.svg` 后重新执行 `npm run icons`。

## 验证

- `cargo test -p ark-desktop dictation` 通过回环服务检查三种协议的真实请求体和认证头，
  验证兼容旧配置、地址拼接、参数冲突、取消、服务拒绝、截断和非转写内容隔离。
- 听写生命周期由桌面 Rust 测试覆盖。Windows 另有两个可选集成测试，需系统自带简体中文识别器、
  默认录音设备及 `ARK_TEST_DICTATION_WAV` 指向内容为“请帮我检查一下代码”的普通话 PCM WAV。
  运行 `cargo test -p ark-desktop dictation -- --include-ignored` 检查输入设备初始化与音频文件转写。
  测试不采集麦克风声音。实机录音、设备切换和 macOS 授权流程需在对应系统上单独验收。

- `npm --prefix apps/ark-desktop test` 验证版本同步、归档校验和旧包保护、根 `npm run dev`、Tauri 与 Vite 编排配置
  （含系统通知命令的桥接断言）、外部链接使用 opener plugin、NSIS sidecar 精确路径终止及本地/CI 门禁命令。
- `cargo test -p ark-desktop` 覆盖 health 响应判定、就绪等待、托管运行时停机（已退出不发送/不等待、超时前不
  终止、提前退出不等满预算、退出后清理自有进程组）与导航守卫的 origin 判定。
- `npm --prefix apps/ark-desktop run build:web` 验证生产 Web 构建把 API origin 指向桌面专属 loopback。
- `scripts/verify.ps1 -Scope desktop` 与 CI 独立 desktop job 依次执行 `cargo check -p ark-desktop`、Node
  宿主测试和生产 Web 构建；`cargo check -p ark-desktop`、`npm run dev` 验证 Rust 宿主与真实窗口/sidecar；
  Windows GNU 工具链必须提供 `dlltool.exe`，否则这是环境失败，不得将其表述为代码通过。
- NSIS hook 用 `makensis` 编译包含 `NSIS_HOOK_PREINSTALL`/`NSIS_HOOK_PREUNINSTALL` 的最小安装脚本检查语法；
  同一 Windows harness 还验证临时脚本实际生成、PowerShell 可解析，以及只结束目标安装路径的进程。真实升级
  仍需在 Windows 交付环境验证文件占用与回滚。

## 应用页隔离（当前实现）

桌面延用同一 Web 渲染层和本地 HTTP 鉴权。主文档 CSP 限制 frame-src，允许脚本加载本机资源
与 blob，应用页再通过 srcdoc、独立 CSP 和 sandbox 限制外部资源及导航。未增加 Tauri 命令。
页面没有可用的原生 IPC，导出由宿主在确认和目录选择后处理。

Windows 的 WebView2 也会在子框架中运行 Tauri 初始化脚本。桌面使用 `invoke_system`，
只在顶层窗口建立带调用密钥的 JSON 消息通道，沿用 Tauri 的命令、请求校验和回调。
子框架在文档创建期将 `__TAURI_INTERNALS__.postMessage` 固定为空值，将 Wry 转发所依赖的
`window.chrome` 固定为 undefined。两者必须不可写且不可配置，否则 SDK 拒绝挂载页面。
后续升级 Wry 时应一并核对原生转发实现以及沙箱的实机回归。

Windows 端把 Web 使用的同一份 `ark-app-sdk.js` 编入桌面程序，主文档声明内置引导能力，
子文档在 DOM 就绪时初始化。这样不依赖不透明来源向 tauri.localhost 发起资源请求。
页面只在来源为 null 的 srcdoc 中接受来自父窗口的一次端口交接。非 Windows 的桌面通道保持原实现。
验收需用真实 WebView2 打开应用，验证顶层命令、子页面拒绝原生访问和重复进入。
