# ark 原子能力 MCP 发现接口设计

> 状态：**当前实现（一期）与已批准计划**。本文定义 ark 对外暴露"可被其它 agent 发现并调用的
> 原子能力"的方式：一个自描述的 `GET /v1/mcp-info` 元数据接口，返回全部工具（名称、说明、
> 参数 schema、对应的 HTTP 方法与路径）与鉴权说明；调用方据此直接调用既有 REST API。
> 早期 v0.4 方案（"把线程、回合、审批、用量、Studio 暴露为 MCP 工具"）中未交付的部分，
> 以本文的现状与计划标注为准。

## 模式：描述式发现，而非协议服务端

参照同类实现（`/api/mcp/server-info` 模式），ark **不**为本能力新启动服务、不实现 MCP JSON-RPC
服务端：工具的执行就是既有 REST 端点本身，元数据接口只回答"有哪些能力、怎么调、怎么鉴权"。
这样工具目录与路由表永远指向同一组端点，不存在第二套执行通道，也不扩大攻击面。

## 端点与鉴权

- `GET /v1/mcp-info`，挂在免鉴权路由组（与 `/health` 同层）：发现先于鉴权是刻意设计，调用方
  需要先读本文档才知道如何取得并携带 token。文档本身不含任何敏感数据。
- 响应结构：

```json
{
  "server_name": "arkd",
  "version": "<构建版本>",
  "transport": "http",
  "auth": {
    "required": "<运行时是否配置了 auth_token>",
    "header": "authorization",
    "description": "把 arkd 启动参数 --auth-token 的值以 `authorization: Bearer <token>` 头随每个 /v1 请求携带（/health 与 /v1/mcp-info 除外）。required 为 false 表示运行时未配置 token（本地显式放开，不是默认安全）。"
  },
  "tools": [ { "name": "...", "description": "...", "inputSchema": {}, "http": { "method": "POST", "path": "/v1/threads" } } ]
}
```

不包含 `resources`/`prompts` 等 MCP 协议工件字段：本文档是纯 HTTP 发现接口，不承载协议握手。

- 每个工具带 `http.method` + `http.path`（路径参数以 `{id}` 等占位），调用方替换占位后直接请求。
  成功状态码遵循既有 REST 语义（创建 201、启动回合 202、普通读取 200、无内容删除 204）。
- 错误结构与 REST 一致（`code`/`message`/`detail`），不因从元数据入口发现而变化。

## 工具目录

工具名与获准发现的 REST 操作一一对应（`<资源>_<动作>` 蛇形命名，ASCII）。
`ark-server/src/api/routes.rs` 中每条声明同时指定 HTTP 方法、路径、处理函数与发现策略。
`Listed` 关联 `service/mcp_tools.rs` 中已有的工具名与说明。`Excluded` 和 `PendingReview`
都需要写明原因。处理发现请求时，仅返回名称、方法和路径完全匹配的已批准项。
新增操作需要显式选择策略，待审操作一律不发布。发现策略不参与鉴权。
`ark-contract` 是 wire 字段的唯一真源，
因此 inputSchema 保持精简：路径参数与调用方必须写对的少量字段逐项说明；由契约 DTO 建模的请求体
只引用类型名（如 `TurnRequest`，生成物见 `web/src/generated`），**不**逐字段抄写——照抄字段就是
第二份会漂移的清单。`ark-server` 新增对集成测试的路由一致性探测（见下），保证目录与路由表一致。

一期目录覆盖全部已落地路由族：

- 线程族：list/create/get/update/delete/delete_by_workspace/fork/rewind/compact/export/review/
  events(SSE)/usage/skills/skills_refresh/goal/todos 读写；
- 回合族：start/get/steer/interrupt，以及审批 `approval_resolve`、用户输入 `user_input_resolve`；
- workbench：plan/changes/files/terminal/goal/todos 读写；
- 定时任务：list/create/update/delete/run；
- memory、attachments（上传/读取/删除/内容/诊断/线程关联）；
- child-runs 管理族（list/get/delete/abort/steer/resume/thread/events）。`child_run_resume`
  要求路径参数 `child_id`、查询参数 `parent_thread_id` 和请求体 `body`，其中
  `ResumeChildRequest.text` 必须包含非空白字符。旧客户端发送空对象会收到 HTTP 400。
- 平台管理面（providers、skills、workspace、mcp servers、plugins、runtime info/tools/capabilities、
  config、subagents、sessions resume、debug llm-rounds、`usage_total`、shutdown）。

当前显式注册 135 个 HTTP 操作，按方法和路径计数，不含自动处理的 HEAD 与 OPTIONS。
其中 83 个列入发现，22 个明确排除，30 个待审。逐项策略与原因以路由声明为准。

明确排除的 22 项包括以下操作。

- 本地应用的打开、状态确认、任务发起、订阅、取消、读取来源、撤回来源、Code 工单和关闭共九项。
- `/health` 和 `/v1/mcp-info` 两个开放入口。
- 桌面听写的连接读取与默认语音模型设置、返回完整凭据的单个供应商编辑读取。
- 原生选择目录、打开日志目录两项本地桌面交互。

- `/v1/user-input/{id}`：`/v1/user-inputs/{id}` 的遗留兼容别名，目录只登记规范路径；
- `/v1/child-runs/{child_id}/cleanup`：维护占位 stub（回答结构化 not_implemented），无能力可调；
- `/v1/runtime/tuning`、`/v1/connector-env`、`/v1/runtime/model-providers`：milestone 未落地的
  占位路由，同样只回答 not_implemented；
- `GET /v1/threads/{id}/todos`（读）：todos 的读侧与 goal 共用 `thread_plan` 投影，目录以
  `thread_plan` 承载读取、以 `thread_todos_set/clear` 承载写入。

待审的 30 项包括两种链路分析、工作区文件预览、持续目标控制、9 项插件生命周期与外部服务启用、
9 项[插件中心](plugin-center.md)目录、下载与安装操作、
8 项 IM 渠道、绑定与登录操作。插件的升级预览与确认均在待审范围内，卸载的可选查询参数不增加操作数。
审批范围和敏感信息边界确认前保持不发布。

## 非目标（一期不做，后续需求另立）

- MCP JSON-RPC 协议服务端（stdio 子进程或 streamable-HTTP 的 initialize/tools/list 握手）：
  若未来某类客户端只能走协议而非 REST，再立需求设计；
- `tools/run` 式统一执行器：ark 的 REST 已是原子接口，增加执行器只会复制鉴权与错误语义；
- 工具级 grant/审批作用域：启动回合、审批 resolve 等敏感能力继续受既有 gate 与 token 模型约束，
  不在元数据层新增权限模型。

## 验收与验证

- 注册表单测：工具名唯一、`http.path` 均以 `/v1/` 开头、inputSchema 均为 object 且
  "逐项列出 properties" 或 "引用 body 类型名"（`Body shape:` 前缀）二选一、
  method 属于 GET/POST/PATCH/DELETE；按路由族设最小数量断言，防止整族静默缩水。
  由 ark-server 内部类型建模的请求体（如 `UpsertProviderBody`）必须如实标注
  "defined in ark-server, not a contract DTO"，不得指向契约生成物。
- `cargo test -p ark-server --lib discovery_tests` 双向检查原始说明和路由声明，拒绝缺失、
  重复、名称或方法或路径不匹配、遗漏排除原因，以及待审项被错误登记。
- `cargo test -p ark-server --test mcp_info_surface` 对每个已登记的 `method+path` 发起真实
  路由请求。空体 404 和 405 都表示未命中对应操作。处理函数返回的结构化业务 404 合法。
- handler 测试：`/v1/mcp-info` 返回 200、`auth.required` 随 token 配置变化（且配置后受保护路由
  对无 token 请求返回 401，语义闭环）、`version` 为构建版本。
- 真实运行时自测（2026-11-01，本地确定性模型，无凭据）：对 live `arkd` 执行 35 项端到端检查
  （按文档逐族调用 thread/turn/workbench/schedule/memory/attachment/child-runs/平台观测工具，
  含错误语义与状态码断言）全部通过；自测暴露的 `run_now` 忽略任务级 `enabled` 缺陷已修复
  并回归。
