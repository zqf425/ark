# ark-memory-plugin

记忆插件。本文档记录该模块的**当前实现**、已批准计划与待决边界；目标态不写成既成事实。

## 1. 定位与约束

记忆插件是一个**独立 workspace crate**（`crates/ark-memory-plugin`），以目录插件
（directory plugin）形态分发，不进默认打包。

红线（来自整体架构 §3 与设计 §7.7）：

* **不依赖 `apps/arkd`**：crate 依赖只有 `ark-common` / `ark-ports` / `ark-plugin` / `ark-mcp`
  以及序列化与时间库。它不 import `arkd` 的任何模块。
* **不依赖 `ark-agent` / `ark-store` / `ark-llm`**：记忆插件不参与模型决策循环，
  不直接读写会话存储，不调用模型。
* **只用平台开放能力**：`PluginContext` 暴露的句柄（`kv` / `files` / `cfg` /
  `http` / `log` / `notify` / `metrics`）与 `expose_tool_handlers`。
* **分发形态**：crate 随 `arkd` 编译，组合根把它登记为**内置实现**
  （`wiring::builtin_plugins`）；用户把本 crate 目录（含 `plugin.json`）从插件界面安装后，
  宿主按 id 绑定到该实现并立即生效，卸载即撤回。安装的目录里没有可执行内容。

## 2. 插件能力边界（当前实现）

设计 §7.7 的目录插件是**声明式**的：manifest 里的 `tools[].action` 只有两种
（`ark-plugin/src/domain/directory.rs:176`）：

| action | 语义 | 记忆插件可用性 |
| --- | --- | --- |
| `static` | 原样返回声明好的 payload | 只读、无状态 |
| `http` | 经 `HttpCapability` 发一次受限外呼 | 需要外部记忆服务 |

**纯声明式 action 无法表达"存到本地、按关键词检索"这类有状态逻辑。**
因此记忆插件的本体不写成 `action`，而是：

* 用 `expose_tool_handlers` 注册**带 handler 的进程内工具**（`ark-mcp` 的
  `McpHandler`，真实实现，不是 `expose_specs` 的 `Unavailable` 占位）；
* 用 `PluginContext.kv` / `.files` 落盘，二者主机侧已按 plugin id 物理隔离。

这条路径的宿主是"进程内装载本 crate 的 arkd"。它与"界面安装"的桥是
`ark-plugin` 的内置实现绑定（`service/builtin.rs`）：目录里的 `plugin.json` 必须与本 crate 的
manifest 完全一致且不得声明 `tools`/`ui`/`provision`，宿主才会用本实现服务该目录。

## 3. 存储模型（当前实现）

三级记忆，全部落在插件自己作用域内：

| 层 | 载体 | 键/路径 | 用途 |
| --- | --- | --- | --- |
| 短期 | `ScopedKv` | `<plugin_id>::m:<id>` | 当轮快速读写 |
| 长期 | `ScopedFiles` | `data/plugins/ark.memory.core/memories/<id>.json` | 持久化、可人工检查 |
| 索引 | `ScopedKv` | `<plugin_id>::idx` | 关键词倒排，避免全量扫描 |

`ScopedKv` 是同步且内存驻留的（`isolation.rs:131`），`ScopedFiles` 是唯一跨重启载体，
所以**写路径先落文件、后更新 KV 索引**；启动时以文件为准重建索引。这与
`ark-store` 的"日志是唯一真源、索引可重建"规则一致。

### 3.1 索引的并发不变量

`FileService` 既不能枚举目录也不能删除文件，因此 id 清单必须由插件自己维护一份文件
（`memories.index`）。这份清单**每次变更都整文件重写**，因此"读 ids → 追加 → 回写"不是
原子操作：两个并发 `memory_store` 会读到同一份旧清单、各自回写，导致一条记录的 JSON
在磁盘上存在却无法被检索到。

清单的每一行是 `id` 或 `id created_at`：带时间戳让 `list` 能先排序再只读返回的那一页，
否则一次 `memory_list` 就要读一遍全部记录。清单通过"写临时文件 + `rename_relative`"发布，
被中断的写不会截断这份唯一的 id 来源。

`MemoryStore` 因此持有一把 `Mutex<()>`，`index_add` / `index_remove` /
`rebuild_index` 都在锁内完成读改写。锁只在索引更新期间持有，不跨模型调用、不跨
`await`（这三个方法都是同步的）；四个工具的 handler 把整次读写放进 `spawn_blocking`，
不占运行时 worker。

`rebuild_index` 只丢弃墓碑，读失败的 id 一律保留：读失败与"文件暂时被占用"无法区分
（Windows 上很常见），丢弃会让一条仍然存在的记忆永久不可达。

**清单只存一份，不做 KV 缓存。** 早期版本在 `ScopedKv` 里缓存了一份 id 列表，作为
读路径的加速；那是纯粹的性能优化，却引入了正确性缺陷：冷启动的读在**不持锁**的情况下
用文件内容回填缓存，这次回填可能落在另一个写入方的更新之后，把索引永久钉在旧列表上
（读路径信任缓存，且此后没有任何对账会再查文件）。缓存已删除，`ids()` 直接读文件。
清单很小、每次工具调用读一次，相比 `list` 本来就要逐条读记录的开销可以忽略。

回归测试 `concurrent_writes_do_not_lose_index_entries`、
`concurrent_delete_and_store_keep_the_index_consistent` 与
`concurrent_readers_never_see_a_stale_id_list` 守着这条不变量；修复前 8 个并发写
只剩 1 条可读（7 条丢失），修复后 8 条全部可读且重启后仍可读。

记忆条目（wire 形状在插件内部定义，不进 `ark-contract`，因为它不跨进程）：

```json
{
  "id": "mem_<uuid>",
  "text": "...",
  "tags": ["preference"],
  "source": "manual|turn",
  "created_at": "2026-11-19T09:00:00Z"
}
```

### 3.2 删除语义

`FileService` 没有 unlink，所以"删除"不是删文件，而是**把文件重写成墓碑**：正文、
标签、来源全部清空，只留 `id`、`created_at` 和 `deleted: true`。

这不是洁癖：如果只置标记而不清正文，一条"已删除"的记忆的明文仍然躺在磁盘上可被读取，
那是真实的隐私问题。清空后残留成本只是一条记录一个小 JSON。

回归测试 `deleting_erases_the_payload_from_the_file` 断言删除后文件里既搜不到正文
也搜不到标签，但墓碑标记还在。

**已知残留**：墓碑文件本身无法回收，会随时间累积。彻底解决需要宿主给
`FileService` 加 `remove_relative`；在那之前，插件侧能做的到此为止。

## 4. 工具面（当前实现）

以 `<plugin_id>.<tool>` 发布：

| 工具 | 入参 | 行为 |
| --- | --- | --- |
| `memory_store` | `text`, `tags[]`, `source?` | 写入一条记忆，返回 id |
| `memory_search` | `query`, `tags[]?`, `limit?` | 关键词 + 标签过滤检索 |
| `memory_list` | `limit?` | 按时间倒序列出 |
| `memory_delete` | `id` | 删除一条（KV + 文件 + 索引） |

检索刻意只做**关键词 + 标签**，不做向量检索：嵌入模型属于 `ark-llm`，插件无权访问，
用 HTTP 外呼嵌入会让"本地记忆"变成需要联网的功能。向量检索记为待决（§5）。

## 5. 与 arkd 现有能力的关系和缺口

### 5.1 已具备

* `PluginContext::expose_tool_handlers` 能注册真实现工具（`ark-mcp` 提供）。
* `ScopedKv` / `ScopedFiles` 提供按 plugin id 隔离的存储与目录包含校验。
* `ScopedConfig` 提供按插件分键的配置。
* `POST /v1/runtime/plugins/{id}/enable` + `provision` 段提供"检测 → 用户确认 →
  安装 → 注册 MCP server"的受控启用流程，安装命令限定在
  `npm|pnpm|yarn|brew|cargo` 白名单（`directory.rs:276`）。
* `GET /v1/runtime/plugins` 已能报告每个插件的 pages/panels/tools 与诊断。

### 5.2 缺口（本插件遇到的问题，需要宿主侧决策）

1. ~~**无动态装载入口。**~~ 已由 `docs/requirements/plugin-installation.md` 补齐：
   install / uninstall / reload / activate / deactivate 五个入口运行时生效，并且每次操作
   都会重算拓扑。
2. ~~**进程内 handler 与目录插件是两条路。**~~ 已由 `ark-plugin` 的内置实现绑定补齐：
   组合根登记本 crate，目录里的 `plugin.json` 与实现 manifest 一致即可绑定。
3. **`provision.install` 只有命令白名单，没有来源治理。** `cargo` 在白名单里，
   但 manifest 只能给 `command` + 静态 `args`，没有版本/源约束，也没有摘要校验。
   用它安装一个二进制属于**执行第三方代码**，需要单独的信任设计，本次不启用。
4. **`ScopedKv` 无持久化。** 它是 `BTreeMap`，进程退出即丢。所以本插件把文件当
   唯一真源，KV 只作加速；若宿主未来给 `ScopedKv` 加持久化，这一层可以简化。
5. **无事件订阅。** `HostHandles.events` 在 `arkd` 装配时是 `None`
   （`apps/arkd/src/plugin_host.rs:150`），插件无法监听回合结束来自动沉淀记忆，
   因此 `source: "turn"` 目前只能由模型显式调用 `memory_store` 产生。
6. **`FileService` 仍不能枚举目录。** 宿主已补 `remove_relative` / `rename_relative`
   （索引因此可以原子发布），但没有 `list_relative`，id 清单仍要插件自维护。

### 5.3 缺口归属判定：哪些是 arkd 能力缺失，哪些是 code 界面缺失

用户需求是「在 code 界面增加插件安装的入口」。要回答"缺的内容是 arkd 的能力还是 code 界面的功能"，
必须把一条安装链路拆成四段，逐段看谁缺：

| 环节 | 现状 | 缺在谁身上 |
| --- | --- | --- |
| 1. 把一个插件包交付到本机 | 无。没有下载/校验/落盘的任何入口 | **arkd**（需要 install 路由 + 来源校验） |
| 2. 让 arkd 认识新插件 | 无。`scan()` 只在 `load_host` 里调一次，而 `load_host` 只在 `wiring::build` 里调一次，`wiring::build` 每个进程只跑一次（`main.rs:65` / `headless.rs:65`） | **arkd**（需要 `PluginHost::load_from_path` / `reload`） |
| 3. 把状态与结果报给前端 | 部分。有 `GET /v1/runtime/plugins`，但只报**已加载**的；无 install 端点 | **arkd** |
| 4. 在 code 界面画出安装入口与进度 | 无。`web/src/features/workbench/panels/PanelSlot.tsx` 只有 `changes`/`plan`/`subagents`/`file`/`terminal` 五个面板，没有任何插件相关 UI | **前端**（但见下方依赖） |

**结论：主干阻塞在 arkd，不在前端。**

三段后端能力是前端无法单方面补齐的：

1. **没有 install 路由。** `crates/ark-server/src/api/routes.rs` 里 plugin 相关只有三条：
   `GET /v1/runtime/plugins`、`GET .../{id}/provision`、`POST .../{id}/enable`。没有任何
   install / uninstall / reload。
2. **没有动态装载。** `PluginHost` 的公开方法只有 `with_mcp_bus` / `attach_mcp_servers` /
   `root` / `report` / `diagnostics` / `unload` / `host_report` / `hook_audit_sink`
   （`crates/ark-plugin/src/service/host.rs`）。`unload` 只做内存注销，不能反向加载。
   插件目录在进程启动时被扫一次，之后不再重扫。
3. **`provision` 不能替代。** 它的 `install` 装的是**外部 MCP server 进程**
   （`McpServerProvision { id, command, args, allow_tools }`），不是往 `plugins/` 里写入
   一个新插件目录；它的 `detect`/`install` 是执行本机安装命令（白名单
   `npm|pnpm|yarn|brew|cargo`），语义是"让某个已存在的插件变得可用"，不是"装入一个新插件"。

前端这一段缺的是入口位置：用户明确说 code 界面，而当前实现放在 settings 页
（`web/src/features/settings/components/PluginsSection.tsx`）。但前端即使加了按钮也无事可做——
没有被它调用的后端端点。所以顺序必须是 **先补 arkd 能力，再在 code 界面加入口**。

## 6. 已批准计划

* 本次只交付 §3、§4 描述的能力，形态为**随 arkd 编译的进程内插件**，
  由 `arkd` 组合根在插件装配阶段注册；manifest 只用于报告与界面展示。
* 插件管理界面复用 `settings -> Plugins` 已有的只读诊断面板，不新增页面，
  不引入新的前端依赖。

## 6.1 本次实际交付范围

| 项 | 状态 |
| --- | --- |
| `crates/ark-memory-plugin`（4 个工具 + 测试） | 已实现并通过 |
| `docs/modules/ark-memory-plugin.md` | 已实现 |
| settings 页增加「安装插件」说明区（i18n 中英文） | 已实现，但**位置与需求不符**（用户要求 code 界面） |
| 从界面**真正安装**第三方插件 | 已实现（`docs/requirements/plugin-installation.md`） |
| 记忆插件接入 arkd | 已实现：组合根登记为内置实现，安装本 crate 目录即生效 |
| code 界面插件面板 | **未实现**，仍只有 settings 入口 |
| 安装 → 运行 → 卸载的端到端回归 | 已实现（`apps/arkd/src/plugin_host/tests.rs`） |

关于「从界面安装」的现状：动态装载入口已由 `docs/requirements/plugin-installation.md` 补齐，
本插件的安装形态是「把本 crate 目录装进插件根」，宿主按 id 绑定到组合根登记的内置实现，
无需重启。来源校验仍然不做（用户决策），安装路径必须是已存在的绝对路径。

## 7. 待决

* **code 界面插件入口**：后端端点已就位，需要在
  `web/src/features/workbench/panels/PanelSlot.tsx` 增加一种插件面板，而不是继续放在
  settings 页。
* 记忆插件是否要支持向量检索（需要宿主开放嵌入能力或允许 `ark-llm` 外呼）。
* 是否需要「回合结束自动沉淀记忆」（需要宿主开放事件或钩子）。
* **`FileService` 缺少目录枚举。** 宿主已补 `remove_relative` 与 `rename_relative`
  （索引因此可以原子发布），但 id 清单仍要插件自维护；补上 `list_relative` 后可以去掉
  这处绕行。墓碑文件也仍无法回收。