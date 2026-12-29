# ark-memory-plugin

本模块提供模型显式调用的本地记忆工具。设置页的[用户长期记忆](../requirements/memory-store.md)由独立服务维护，两者不共享文件或自动注入策略。

## 1. 定位与约束

`crates/ark-memory-plugin` 的实现随 `arkd` 编译，使用时从设置页安装本地目录。

依赖约束见[整体架构](../rust-rewrite-design.md)和[宿主设计](ark-plugin.md)。

* 生产环境的内部依赖为 `ark-common`、`ark-ports`、`ark-plugin` 和 `ark-mcp`。
* 记忆插件不参与模型决策循环，不直接读写会话存储，不调用模型。
* 组合根在 `wiring::builtin_plugins` 中登记内置实现。安装含 `plugin.json` 的目录后，
  宿主按 id 绑定到该实现。宿主只加载编译时登记的实现，不执行安装目录中的代码。

## 2. 插件能力边界（当前实现）

目录插件清单中的 `tools[].action` 支持两种声明式操作。

| action | 语义 | 记忆插件可用性 |
| --- | --- | --- |
| `static` | 原样返回声明好的 payload | 只读、无状态 |
| `http` | 经 `HttpCapability` 发一次受限外呼 | 需要外部记忆服务 |

本地存储和关键词检索依赖持久状态，记忆插件使用宿主提供的两个入口。

* 用 `PluginContext::expose_tool_handlers` 注册实现 `ark_mcp::McpHandler` 的进程内工具。
* 用 `PluginContext::files()` 读写宿主按插件 id 隔离的文件。

`ark-plugin` 的 `service/builtin.rs` 要求目录中的 `plugin.json` 与本 crate 的 manifest
完全一致，且不得声明 `tools`、`ui` 或 `provision`。

## 3. 存储模型（当前实现）

记录与索引都在 `<data_dir>/plugins/ark.memory.core/` 下，由 `ScopedFiles` 限制访问范围。
写入先保存 `memories/<id>.json`，再更新 `memories.index`。关键词检索按清单逐条读取记录。
启动时 `rebuild_index` 核对清单已列出的记录，无法自动找回未登记的文件。

### 3.1 索引的并发不变量

`FileService` 不提供目录枚举，因此插件自己维护 id 清单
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
清单很小、每次工具调用读一次，列出记录时另外读取所需条目。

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

删除时先把文件重写成墓碑，清空正文、标签和来源，只留 `id`、`created_at` 和
`deleted: true`，再从清单移除 id。读取时跳过墓碑，即使写完文件后清单更新被中断也不会展示原文。

回归测试 `deleting_erases_the_payload_from_the_file` 断言删除后文件里既搜不到正文
也搜不到标签，但墓碑标记还在。

宿主已提供 `remove_relative`，当前插件仍保留墓碑文件。

## 4. 工具面（当前实现）

以 `<plugin_id>.<tool>` 发布：

| 工具 | 入参 | 行为 |
| --- | --- | --- |
| `memory_store` | `text`, `tags[]`, `source?` | 写入一条记忆，返回 id |
| `memory_search` | `query`, `tags[]?`, `limit?` | 关键词 + 标签过滤检索 |
| `memory_list` | `limit?` | 按时间倒序列出 |
| `memory_delete` | `id` | 清空记录并移出清单 |

检索刻意只做**关键词 + 标签**，不做向量检索：嵌入模型属于 `ark-llm`，插件无权访问，
用 HTTP 外呼嵌入会让"本地记忆"变成需要联网的功能。向量检索仍待决。

## 5. 安装、运行与验证（当前实现）

设置页「插件」支持从已存在的本地绝对路径安装。宿主复制目录、绑定内置实现并重算依赖，
也支持停用、启用、重载和卸载。更新包仍须匹配编译进宿主的实现。`memories/` 与
`memories.index` 属于插件私有数据，包内禁止携带。卸载默认由宿主保留这些文件，
同 ID 重装时恢复。卸载时明确选择清除数据才会删除它们，独立的用户长期记忆不受影响。
生命周期约定见[插件安装与卸载](../requirements/plugin-installation.md)。
本插件不声明[外部工具启用流程](../requirements/plugin-provisioning.md)。

`GET /v1/runtime/plugins` 展示宿主报告。用 `cargo test -p ark-memory-plugin` 验证记录、
索引与工具，用 `node scripts/check-change-impact.mjs crates/ark-memory-plugin/src/lib.rs`
查找注册到父子回合的跨层验证入口。

## 6. 待决

* 是否增加向量检索，以及嵌入能力的宿主边界。
* 是否支持回合结束自动沉淀记忆。当前 `HostHandles.events` 未注入，插件通过显式
  `memory_store` 调用写入。
* 是否提供目录枚举以核对未登记的记录，以及如何回收墓碑。
