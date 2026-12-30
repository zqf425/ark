# 插件安装与卸载

设置页支持本地目录插件的运行时安装、升级、卸载、启停与重载。
版本预览、确认和回滚见[本地插件版本切换与数据保留](plugin-upgrade.md)。

## 1. 背景（历史）

首版插件宿主只在启动时扫描目录，卸载仅清理内存注册。设置页和运行时目录操作补齐了
这条链路。[记忆插件](../modules/ark-memory-plugin.md) 是通过目录绑定内置实现的实例。

## 2. 范围

**做**：

1. `POST /v1/runtime/plugins/install`：把一个已存在于本机的目录装入插件根并立即加载。
2. `DELETE /v1/runtime/plugins/{id}` 卸载插件，撤下页面、面板和工具并删除安装副本。默认保留私有数据。
3. `POST /v1/runtime/plugins/{id}/reload`：重新读取该插件目录并重新注册。
4. 设置页 `Plugins` 区块提供安装、打开应用、升级、启停、卸载与重载入口。

**不做**（明确排除，避免被误认为遗漏）：

* **不验证包来源和签名**。用户自行确认本地 `plugin.json` 和随附内容可信。风险与边界见 §5。
* 本地安装处理已解压目录。远程下载、校验和确认安装见[插件中心](plugin-center.md)。
* 不改变目录插件的声明式能力边界（`static`/`http` action、`expose_specs`）。

## 3. 契约

### 3.1 请求/响应

```text
POST /v1/runtime/plugins/install
{ "source_path": "/abs/path/to/plugin-dir" }
-> PluginHostReport            // 装入后的完整报告，前端刷新用

DELETE /v1/runtime/plugins/{id}?delete_data=false
-> PluginHostReport

POST /v1/runtime/plugins/{id}/reload
-> PluginHostReport
```

以上操作返回完整 `PluginHostReport`，其中包含变更后的依赖状态。卸载参数 `delete_data`
省略或为 `false` 时保留数据，只有 `true` 请求清除。旧客户端无需修改请求。

### 3.2 `source_path` 的约束

* 必须是绝对路径，且目录存在。
* 目录内必须有可解析的 `plugin.json`（`DirectoryManifest`），且 `validate()` 通过。
* 目标名是 `<plugins_root>/<manifest.id>`。已安装同 ID 时 `install` 返回 409，
  替换包使用预览与确认流程。`reload` 只重读已安装目录，不复制新的源包。

复制语义：**复制**而不是移动或软链。理由：源目录常是用户的工作副本（例如
`crates/ark-memory-plugin/`），移动会破坏它；软链会让插件根依赖外部路径的存活。

## 4. 实现

### 4.1 端口（`ark-ports`）

`PluginHostService` 的目录操作与 `report`、`enable` 共用同一个宿主。
`uninstall` 默认调用 `uninstall_with_options` 并保留数据。版本切换另走 `preview_upgrade` 和 `upgrade`。

```rust
async fn install(&self, source_path: &Path) -> Result<PluginHostReport>;
async fn uninstall(&self, plugin_id: &str) -> Result<PluginHostReport>;
async fn uninstall_with_options(&self, plugin_id: &str, options: PluginUninstallOptions) -> Result<PluginHostReport>;
async fn reload(&self, plugin_id: &str) -> Result<PluginHostReport>;
async fn deactivate(&self, plugin_id: &str) -> Result<PluginHostReport>;
async fn activate(&self, plugin_id: &str) -> Result<PluginHostReport>;
```

`async` 而不是同步：复制、删除与重扫是阻塞文件 IO，必须经 `spawn_blocking` 离开运行时
worker；卸载还要撤销该插件注册的外部 MCP server，这一步本身是异步的。端口已经是
`async_trait`，不引入新机制。

### 4.2 宿主（`ark-plugin`）

`PluginHost` 复用启动时的宿主句柄与注册校验。

1. **`handles: HostHandles`**：`load_host` 把 handles 交给 `PluginRegistry` 后没有留存，
   而运行时再装一个插件必须能再造一个 `PluginContext`。`HostHandles` 已经是 `Clone`。
2. **`register_one(&self, plugin: Arc<dyn Plugin>)`**：`PluginRegistry::load` 取
   `&[Arc<dyn Plugin>]` 且会重算整张拓扑，不能用于增量装载。单插件注册路径复用同一条
   `register` 失败降级规则，并且与启动路径同规则：自依赖是环、依赖必须**版本兼容**
   （不只是"已加载"）。
3. **按 id 保存注册时的完整声明**：卸载/停用要撤下外部 server，重扫后要按实际启动的
   集合重建声明集合。

#### 磁盘操作

* `install` 校验清单后暂存新包，合入同 ID 已保留的数据，再切换到 `<root>/<id>`。
  注册失败尝试回滚，保留的数据不会被失败的安装消耗。目录事务与升级共用
  [插件宿主](../modules/ark-plugin.md)的 `package_swap`。
* 每次复制限制 20,000 个条目、128 MiB、最大目录深度 64。拒绝符号链接、特殊文件、宿主保留路径和
  与插件根存在包含关系的源目录。宿主生成 `.ark-package-files.json` 区分包资源和私有文件。
  无清单记录的旧包只识别 `plugin.json` 和明确声明的页面与提示词资源。未声明文件按私有数据处理，
  包括 `ui/`、`prompts/` 下的文件。与新包内容冲突时拒绝覆盖，已撤销注册的升级恢复成功后返回 `plugin_upgrade_rolled_back`。
* `uninstall` 与 `deactivate` 都先写 `.disabled`，撤销目标及其直接和间接依赖方，
  然后处理外部服务。卸载默认将私有文件保存在 `<root>/.ark-packages/<id>/retained/`，
  不保留停用标记和外部服务启用状态。选择清除时删除该插件的私有文件、配置、KV 和托管凭据。
  清理失败会返回错误，已经撤销的授权保持失效。启动时检查未完成的目录事务，不保证断电持久性。
* `reload` 先撤销旧注册，再读取该目录并注册。注册或发布失败时，按实际存活的插件集合撤销
  依赖方，保留无关插件。失败候选不在该操作内再次装载。
* 变更操作通过 `PluginHost::refresh` 重算磁盘拓扑并加载候选后再核对实际
  存活的依赖，重建 provision 声明并整体替换报告。

### 4.3 内置实现绑定

声明式 action 表达不了有状态能力，因此组合根可以登记本进程编译进来的实现
（`BuiltinPlugins`）。目录里出现同 id 的 `plugin.json` 时由该实现提供服务，文件必须与实现的
manifest 完全一致且不得声明 `tools`/`ui`/`provision`，否则 `plugin_declaration_mismatch`。
记忆插件走的就是这条路径（见 `docs/modules/ark-memory-plugin.md`）。

### 4.4 HTTP（`ark-server`）

handler 负责转发和错误映射，规则留在宿主。

| 情况 | HTTP |
| --- | --- |
| 路径不存在 / 无 `plugin.json` / manifest 非法 | 400 `ValidationError` |
| 同 id 已存在 | 409 `Conflict` |
| 卸载不存在的插件 | 404 `NotFound` |
| 没有挂 plugin 服务 | 503 |

### 4.5 前端（`settings`）

* 设置页通过桌面目录选择器或手填绝对路径安装。重复安装提示从插件卡片更新。
* 卡片展示可见的应用入口，已停用插件也可更新。升级、同版本重装和降级均需确认，
  增加权限与降级分别勾选。操作后刷新插件报告、工具和能力目录。
* 卸载弹窗默认不勾选清除数据。明确勾选且服务端返回成功后，当前客户端才删除该插件
  所有页面的本机偏好。其他浏览器、安装源目录、导出文件和第三方程序不受影响。

## 5. 风险与边界（包来源由用户核实）

1. **`plugin.json` 是不可信输入。** [应用插件](plugin-apps.md)的脚本可在隔离页面内运行，普通工具的 `http.allow`
   会让 arkd 代它发起外呼、`ui.pages`/`panels` 会占据界面、`tools[].action` 会暴露
   给模型。装入一个恶意 manifest 相当于把这些能力交出去。
2. **`provision.install` 会把命令加进白名单可执行集。** 装了带 `provision` 段的插件
   后，用户点「启用」会执行它声明的 `npm`/`cargo` 等安装命令。这是**执行第三方代码**，
   本需求不改变这条既有语义，只让"把插件装进来"变得容易。
3. **卸载需二次确认。** 默认保留的数据在同 ID 重装后可再次使用，请确认发布者可信。
   主动清除的数据无法恢复。
4. 缓解措施（本需求范围内）：安装路径必须是已存在的绝对路径，不接受 URL；
   复制有条目数与字节数上限、拒绝符号链接、拒绝包含插件根的源目录；
   `uninstall` 前二次确认；每次操作的结果都回显在报告里。

若将来要加校验，位置在 `install` 的复制步骤之前，接口预留为独立函数，不改变路由形状。

## 6. 实现状态（当前）

| 项 | 状态 |
| --- | --- |
| `POST /v1/runtime/plugins/install` | 已实现 |
| `DELETE /v1/runtime/plugins/{id}`（可选 `delete_data`） | 已实现 |
| `POST /v1/runtime/plugins/{id}/upgrade/preview` 和 `POST /v1/runtime/plugins/{id}/upgrade` | 已实现 |
| `POST /v1/runtime/plugins/{id}/reload` | 已实现 |
| `POST /v1/runtime/plugins/{id}/activate`（启用） | 已实现 |
| `POST /v1/runtime/plugins/{id}/deactivate`（停用） | 已实现 |
| `PluginHostReport.disabled` 字段 | 已实现 |
| 设置页安装/打开/升级/启用/停用/重载/卸载 | 已实现 |
| 来源校验 | **按决策不做** |

启停用走 `.disabled` 标记文件：停用写标记并卸载，启用删标记并重新注册。
扫描器跳过带标记的目录且**不产生诊断**——停用是正常状态，不是故障。

安装入口位于设置页。安装会校验目录、清单与声明资源，包来源和签名由用户自行核实。

## 7. 验收

* 装一个目录插件后，其工具立刻出现在 `GET /v1/runtime/plugins` 且可被调用，无需重启。
* 卸载后工具与面板撤销，MCP 可见性声明与 provision 注册的外部 server 一并撤销，目录被删除，
  重启后不再出现。
* 重载后插件贡献按新 manifest 生效。
* 同 id 重复安装返回 409，不覆盖运行中的插件。
* manifest 非法的目录返回 400，且不影响任何已加载插件。
* 装上此前因缺依赖被跳过的插件后，依赖方随之启动；卸载依赖后，依赖方随之撤下。
* [记忆插件](../modules/ark-memory-plugin.md)可安装并调用四个工具。默认卸载后重装可恢复记忆，
  选择清除后重装不会恢复这些记忆。
* 前端明确反馈操作结果，i18n 中英文齐全。

## 8. 待决

* 是否需要"安装来源"的历史记录（审计）。
* 是否需要把 `source_path` 限制在某个白名单根目录下。
* `uninstall` 删除失败时是否要提供"强制清理"入口。
