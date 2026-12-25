# 顶栏帮助菜单需求设计

> 状态：**当前实现**（已实现）。

## 目标

让用户在 Web / 桌面端顶栏一键查看当前运行时版本号，并在系统文件管理器中打开 `arkd` 的实际日志目录，方便排障反馈。

## 范围

- `ConsoleShell` 全局顶栏右侧按钮组新增「帮助」下拉菜单（主题切换与设置按钮之前）。
- 菜单内只读展示当前版本号，并提供「打开日志目录」操作项。
- 不包含在线文档跳转、更新检查、日志内容查看器或日志清理能力。

## 设计决策

1. **版本号以运行时为唯一真源**：复用 `code-session` store 的 `runtimeVersion ?? healthVersion`（由既有 `useRuntimeStatus` 轮询 `/v1/runtime/info` 与 `/health` 写入，状态栏同步在跑），缺失时显示 `—`；帮助菜单自身不新增轮询，也不用构建期常量冒充后端版本。
2. **打开日志目录走后端 HTTP 而非 Tauri 专用 IPC**：纯浏览器（CLI `arkd serve` 同源提供页面）与桌面壳共用同一入口，避免渲染层依赖 `__TAURI_INTERNALS__` 导致纯 Web 不可用。`POST /v1/runtime/log-dir/open` 为受保护路由，返回 `OpenLogDirResponse { path }`。
3. **日志目录由组合根唯一确定**：`arkd` 将 `RuntimePaths.log` 传给 `LogDirectoryOpener` 端口实现（`arkd` 内 `NativeLogDirOpener`），`ark-server` 只调用端口不根据 `data_dir` 猜目录，保证自定义 `--data-dir` 或默认布局下打开的始终是真正写入 `arkd.log` 的目录。
4. **端口隔离与阻塞隔离**：`LogDirectoryOpener` 是同步阻塞端口（建目录 + `open::that`），`ark-server` handler 在 `tokio::task::spawn_blocking` 中调用。端口未装配时返回 503 `runtime_unavailable`；打开失败返回结构化错误（`internal_error`），前端用 error toast 展示详情而不中断页面。

## 验收

- 任意场景（工作台、新任务、审查、设置）点击顶栏「帮助」都能展开菜单并看到当前版本号；再次点击、点击菜单外部或按 `Escape` 关闭菜单。
- 点击「打开日志目录」调用后端接口并在宿主系统文件管理器中打开日志目录，成功/失败均有本地化 toast 提示；请求进行中重复点击不会并发重发。
- 中英双语文案齐全，无硬编码用户文案；菜单组件有单元测试覆盖版本展示、成功/失败路径和关闭交互。
