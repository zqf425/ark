# 插件安装与卸载

本需求补齐「从界面安装插件」这条链路。现状是插件只在 arkd 启动时扫一次目录，
装完必须重启；本需求让它能在运行时装入、卸载并立即生效。

## 1. 背景与缺口

现状（`docs/modules/ark-memory-plugin.md` §5.3 记录了完整拆解）：

| 环节 | 现状 |
| --- | --- |
| 交付插件包到本机 | 无 |
| 让 arkd 认识新插件 | 无：`scan()` 只在 `load_host` 里调一次，`load_host` 只在 `wiring::build` 里调一次，每进程仅一次 |
| 卸载 | 只有 `unload`，纯内存注销、不删磁盘；重启后插件的文件还在，会被重新扫到 |
| 界面入口 | 无 |

## 2. 范围

**做**：

1. `POST /v1/runtime/plugins/install`：把一个已存在于本机的目录装入插件根并立即加载。
2. `DELETE /v1/runtime/plugins/{id}`：卸载插件，撤下其页面/面板/工具，并删除其目录。
3. `POST /v1/runtime/plugins/{id}/reload`：重新读取该插件目录并重新注册。
4. 设置页 `Plugins` 区块的安装/卸载/重载入口。

**不做**（明确排除，避免被误认为遗漏）：

* **不做来源校验**：不校验摘要、不校验签名、不限制来源 URL。用户决策：不校验。
  这意味着装入的 `plugin.json` 与随附内容按"用户已信任本机文件"处理。
  风险与边界见 §5。
* 不做插件市场/下载：本需求只处理"目录已在磁盘上，把它装进来"。
* 不改变目录插件的声明式能力边界（`static`/`http` action、`expose_specs`）。

## 3. 契约

### 3.1 请求/响应

```text
POST /v1/runtime/plugins/install
{ "source_path": "/abs/path/to/plugin-dir" }
-> PluginHostReport            // 装入后的完整报告，前端刷新用

DELETE /v1/runtime/plugins/{id}
-> PluginHostReport

POST /v1/runtime/plugins/{id}/reload
-> PluginHostReport
```

三条路由都返回完整 `PluginHostReport` 而不是单个条目：安装会改变依赖拓扑
（新插件可能让之前 `skipped` 的插件变可用），只有整份报告能表达这件事。

### 3.2 `source_path` 的约束

* 必须是绝对路径，且目录存在。
* 目录内必须有可解析的 `plugin.json`（`DirectoryManifest`），且 `validate()` 通过。
* 目标名是 `<plugins_root>/<manifest.id>`；若已存在同 id 插件：
  * `install` 拒绝（`Conflict`），提示改用 reload 或先卸载。
  * 避免"静默覆盖正在运行的插件"。

复制语义：**复制**而不是移动或软链。理由：源目录常是用户的工作副本（例如
`crates/ark-memory-plugin/`），移动会破坏它；软链会让插件根依赖外部路径的存活。

## 4. 实现

### 4.1 端口（`ark-ports`）

`PluginHostService` 增加三个方法，与现有 `report` / `enable` 同级：

```rust
fn install(&self, source_path: &Path) -> Result<PluginHostReport>;
fn uninstall(&self, plugin_id: &str) -> Result<PluginHostReport>;
fn reload(&self, plugin_id: &str) -> Result<PluginHostReport>;
```

同步而非 async：装载过程只有文件 IO 与内存注册，没有外呼。这与 `unload` 的
同步签名一致，也避免在端口上引入 `async_trait`。

### 4.2 宿主（`ark-plugin`）

`PluginHost` 需要三件当前没有的东西：

1. **`handles: HostHandles`**：`load_host` 把 handles 交给 `PluginRegistry` 后没有留存，
   而运行时再装一个插件必须能再造一个 `PluginContext`。`HostHandles` 已经是 `Clone`。
2. **`register(&self, plugin: Arc<dyn Plugin>)`**：`PluginRegistry::load` 取 `&[Arc<dyn Plugin>]`
   且会重算整张拓扑，不能用于增量装载。新增单插件注册路径，复用同一条
   `register` 失败降级规则（记录 `plugin_load_failed`，不影响已加载的插件）。
3. **按 id 记住 `Arc<dyn Plugin>`**：卸载时要从注册表移除，重载时要重新注册同一个对象。

磁盘侧：

* `install` 把源目录递归复制到 `<root>/<id>`，再调 `register`。
* `uninstall` 先 `unload`（撤注册 + 撤 egress），再删目录。
  删除失败不回滚注册：注册已经撤了，残留目录只会在下次启动被重新扫到，
  这一点写进 `detail` 而不是装作成功。
* `reload` = `unload` + 重新 `scan` 该目录 + `register`。

### 4.3 HTTP（`ark-server`）

三条路由，handler 只做转发与错误映射，规则留在宿主。错误映射：

| 情况 | HTTP |
| --- | --- |
| 路径不存在 / 无 `plugin.json` / manifest 非法 | 400 `ValidationError` |
| 同 id 已存在 | 409 `Conflict` |
| 卸载不存在的插件 | 404 `NotFound` |
| 没有挂 plugin 服务 | 503 |

### 4.4 前端（`settings`）

在 `settings -> Plugins` 增加：

* 「安装」按钮 → 用现有 `pick_folder`（Tauri）或手填路径 → 调 install。
* 每个已加载插件的详情里增加「重载」「卸载」。
* 三者都刷新整份报告（因为拓扑可能变化）。

用户已确认入口放 **settings**（而不是 code 界面）。

## 5. 风险与边界（无校验的后果）

用户明确选择不校验。必须把后果写清楚，而不是隐去：

1. **`plugin.json` 是不可信输入。** 虽然目录插件不执行代码，但它的 `http.allow`
   会让 arkd 代它发起外呼、`ui.pages`/`panels` 会占据界面、`tools[].action` 会暴露
   给模型。装入一个恶意 manifest 相当于把这些能力交出去。
2. **`provision.install` 会把命令加进白名单可执行集。** 装了带 `provision` 段的插件
   后，用户点「启用」会执行它声明的 `npm`/`cargo` 等安装命令。这是**执行第三方代码**，
   本需求不改变这条既有语义，只让"把插件装进来"变得容易。
3. **卸载删目录不可恢复。** `uninstall` 会 `remove_dir_all` 插件根下的该目录。
   前端必须二次确认。
4. 缓解措施（本需求范围内）：安装路径必须是已存在的绝对路径，不接受 URL；
   `uninstall` 前二次确认；每次操作的结果都回显在报告里。

若将来要加校验，位置在 `install` 的复制步骤之前，接口预留为独立函数，不改变路由形状。

## 6. 实现状态（当前）

| 项 | 状态 |
| --- | --- |
| `POST /v1/runtime/plugins/install` | 已实现 |
| `DELETE /v1/runtime/plugins/{id}` | 已实现 |
| `POST /v1/runtime/plugins/{id}/reload` | 已实现 |
| `POST /v1/runtime/plugins/{id}/activate`（启用） | 已实现 |
| `POST /v1/runtime/plugins/{id}/deactivate`（停用） | 已实现 |
| `PluginHostReport.disabled` 字段 | 已实现 |
| 设置页安装/启用/停用/重载/卸载 | 已实现 |
| 来源校验 | **按决策不做** |

启停用走 `.disabled` 标记文件：停用写标记并卸载，启用删标记并重新注册。
扫描器跳过带标记的目录且**不产生诊断**——停用是正常状态，不是故障。

用户已确认：入口放 **settings**（不是 code 界面）；安装**不做校验**。

## 7. 验收

* 装一个目录插件后，其工具立刻出现在 `GET /v1/runtime/plugins` 且可被调用，无需重启。
* 卸载后工具与面板撤销，目录被删除，重启后不再出现。
* 重载后插件贡献按新 manifest 生效。
* 同 id 重复安装返回 409，不覆盖运行中的插件。
* manifest 非法的目录返回 400，且不影响任何已加载插件。
* 前端三个操作都有明确的成功/失败回显，i18n 中英文齐全。

## 8. 待决

* 是否需要"安装来源"的历史记录（审计）。
* 是否需要把 `source_path` 限制在某个白名单根目录下。
* `uninstall` 删除失败时是否要提供"强制清理"入口。