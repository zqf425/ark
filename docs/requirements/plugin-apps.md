# 第三方 UI 应用插件与 Agent SDK

## 当前实现

本地目录插件可以自带 UI、任务提示和纯前端业务逻辑。宿主继续统一提供鉴权、模型、网络、文件选择和资源撤销。
用户通过设置安装、打开、[更新](plugin-upgrade.md)、重载、启停和卸载，插件不自建服务，不要求重新编译 arkd 或 Web。已有静态工具、内置页和面板保持兼容。
同一平台须支持免费节点助手和独立的资讯示例，核心不得识别应用名称。

- plugin.json 复用 ui.pages，应用注册独占 /apps/ 路由和本地单文件 HTML bundle，title 与可选 title_en 供导航。
  agent.actions 只接受包内提示文件及可选 web_search，permissions 声明动作、公开来源读取、私有存储、导出和复制。
  宿主拒绝未知权限、目录穿越、越权工具、无效资源，安装失败不得留部分注册。
- 从 UiCatalog 派生工作台、命令面板和插件卡片入口。隔离页面与宿主通过受限消息桥通信，页面不接收主 token、
  文件路径、Tauri IPC、全局工具及会话数据。语言和主题由宿主提供。用户只应安装信任的本地插件。
- 用户主动运行声明动作，宿主以注册身份绑定独立任务，复用 ark-agent，工具策略限定在执行层。
  不加载项目指令、记忆、Code 工具或任意 MCP，不开放后台自主钩子。模型缺失时搜索仍可执行明确查询。
- /v1/runtime/apps/{page} 提供页面快照、run、任务 events 与 cancel、read、cancel-reads、check 和 close。
  进度流只含当前任务快照，断线重连可读最新状态。取消、超时、停用、卸载、重载、版本切换和退出均撤权；
  页面、任务和来源不得在不同实例间混用。请求和 SSE 契约以 ark-contract 为准。
- 从搜索工具真实结果签发来源引用，用户手填来源另行确认。只读公网 HTTPS，限制大小、重定向、时间和请求数。
  原始正文只返回给请求页面，不写入 Code 对话或模型提示。用户选择导出和剪贴板操作。
- Windows 桌面由主窗口持有原生命令通道，子框架在执行插件前禁用原生转发。内置 SDK 直接引导沙箱，
  避免子页面对桌面资源地址的请求失败。隔离条件不满足时阻止打开并提示原因。
- 验收覆盖双插件、旧插件兼容、权限失败、撤权、跨实例、取消、断线、空搜索、Web 与桌面 CSP。

独占 `code.session` 的单页包使用[应用绑定的 Code 工单](plugin-code-session.md)，通过可信宿主授权项目、
命令与两次决策。该权限不能与普通动作或其他权限混用。上文的临时任务限制适用于 `agent.run`。

## 待决

官方应用的发现与分发见[插件中心](plugin-center.md)。签名、自定义市场、远程脚本、原生扩展、自动后台任务不在本期。

## 当前 SDK 使用方式

可直接安装 [资讯速览](../../examples/plugins/news/plugin.json)，开发者可自行选择前端框架，把样式和经典
脚本内联进一个本地 HTML。插件不依赖 npm 运行环境。打开页面前宿主注入 `window.ark`。

```js
const client = window.ark
const task = await client.agent.run({ action: 'discover', input: { query: 'Rust language' } })
const unsubscribe = task.onProgress(phase => console.log(phase))
const { text, sources } = await task.result()
unsubscribe()
```

- 在按钮处理器中启动任务。操作名对应 `agent.actions[].id`，提示词取自同一声明的包内 Markdown。
  `input` 必须是 JSON 对象。授权前，宿主拒绝序列化后超过 4,096 个 UTF-16 代码单元或 8,192 个 UTF-8 字节的输入。
  声明 web_search 时输入需有不超过 256 个字符的 query。校验通过后，宿主展示应用和输入并请求用户确认。
  工作中可以调用 `task.cancel()`。每个任务只保留最新快照，页面展示阶段和终态，不需要合并增量文本。
- `sources` 含标题、域名和 source_ref。声明 `network.readPublicSources` 后，
  `client.sources.inspect(ref)` 返回正文 content 和新引用 links，`read(ref)` 只返回正文。
  手填 HTTPS 链接使用 inspectUrl 或 readUrl，需要单独确认。新任务会清空旧来源引用。
  应用也可在 run 参数的 fallbackUrl 声明一个无查询参数的 HTTPS 地址，宿主在运行确认框中列明，
  本次最多读取一次且不加入模型输入。调用 client.sources.cancel() 中止在途读取并清空本次来源引用。
- `client.storage.get(key)` 返回字符串或 null，`set(key, value)` 保存字符串。
  插件私有存储属于本机页面偏好，按插件和页隔离。更新时保持两个 ID 可继续读取已有偏好。
  卸载默认保留偏好。勾选清除且服务端卸载成功后，当前客户端删除该插件全部页面的偏好，包括旧页面。
  `client.files.export({filename,content})` 只接收短文件名和文本。宿主确认保存位置。
  `client.clipboard.writeText(text)` 需要用户同意。页面可读取 locale 和 theme。
- 要启用自有检索服务，在设置的 MCP 集成中手工配置名为 `web-search` 的服务，仅允许 `web_search` 工具。
  参数为 query 字符串，结果为含 url 和 title 的数组或含该数组的 results 对象。限制见
  [ark-tool](../modules/ark-tool.md)。有明确配置但服务不可用时停止，不静默换服务。
  未配置时将检索词发往 DuckDuckGo，空结果再尝试 Bing RSS。公开搜索可能限流、变更格式或返回空结果。
- 安装来源是信任边界。第三方脚本虽然在隔离页内运行，仍须考虑 CPU、内存和用户主动提交数据的风险。
  不要向插件提供凭据。发布者应披露模型服务和搜索服务的数据流。

可运行的最小示例、发布包结构和版本切换步骤见[插件开发手册](../../examples/plugins/README.md)。
