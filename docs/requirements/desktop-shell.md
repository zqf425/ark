# 本地桌面应用需求设计

> 状态：**已实现，Windows 交付验证部分完成**。Windows GNU 宿主链接、WebView2 真实窗口、
> 已有 arkd 安全复用与复用模式退出收敛、NSIS 安装包构建均已验证；
> 宿主在空闲 18791 上自行冷启动、以及未知服务占端口的冲突边界仍为外部阻塞：
> 用户真实桌面会话的 `arkd` 长期持有 `127.0.0.1:18791`，而发布收尾要求不得停掉用户进程制造条件，
> 也不得用独立端口的普通 `arkd` 冒充宿主冷启动证据。剩余步骤与证据要求见
> [发布收尾与真实环境验收](release-readiness.md)。

## 目标

让根目录的 `npm run dev` 直接启动原生桌面应用，同时保留 Rust 运行时的独立性：
`arkd` 必须仍可被 CLI、测试和未来远程部署单独使用。

## 范围

- 新增 `apps/ark-desktop` Tauri v2 宿主和根 npm 入口。
- 开发期启动 Vite 和本地 `arkd`；发布期将 `arkd` 打包为 sidecar。
- 为打包 WebView 到受限 loopback API 的通信增加精确 CORS 和 CSP。
- 保持 Web 的 typed HTTP/SSE client、`arkd` 组合根和所有 Agent/plugin 边界不变。

不包含托盘、自动更新、多窗口、任意 shell、运行时重启器、远程运行时、Electron 兼容层，或对 `ark-agent`、
`ark-plugin`、Provider 的任何 UI 耦合。

## 设计决策

1. **使用 Tauri 而非恢复 Electron 管理器。** Web UI 沿用 React；桌面生命周期为独立 Rust 外壳，避免把旧
   Electron IPC/运行时分支带回核心。
2. **`arkd` 保持进程隔离。** 外壳不链接或调用 ark crate，只使用固定参数启动本地进程；这样崩溃隔离、CLI
   可用性和组合根唯一性都不变。
3. **桌面专属 loopback、共享默认根。** CLI/直接 Web 开发继续用 18790；桌面使用 18791。debug/release 都显式传入 `~/.arkd/data` 和 `~/.arkd/workspace`，不再使用 Tauri 应用数据目录、Documents 或仓库根。
   已有监听只有 `/health` 确认是相同版本的 arkd 才复用。异版或无法确认身份的服务只提示冲突，
   不进入工作台，不关闭外部进程，也不切到其他端口共用数据目录。这既避免
   端口碰撞，也避免两个 arkd 并发写同一会话目录。
4. **CORS 白名单而非通配符。** 仅允许 Tauri 自身的跨平台 origin，外部网页不能通过浏览器跨域读取本地 Agent
   API。应用仍仅绑定 loopback。

## 发布版本与归档（当前实现）

根目录 `package.json` 的 `version` 是发布版本入口。修改后在仓库根执行 `npm run build`，
在启动 Tauri 前同步桌面、Web、Tauri 和 Cargo 工作区版本。运行时与状态栏继续报告实际后端版本。

Windows 正式构建成功后，将本次生成且文件版本与根版本一致的 NSIS 安装包归档到仓库根
`releases/`。保留其他版本，同版本重新构建成功后替换原包。归档目录由仓库统一忽略。

## 验收

- 在具备 Windows GNU linker 和 WebView2 的环境，`npm run dev` 打开 ark 原生窗口，并由它启动或复用专属的
  18791 `arkd`。
- 打包命令产出携带同 target triple `arkd` sidecar 的 NSIS 安装包。自定义 Cargo 目标目录时
  仍归档到根 `releases/`。构建失败、只有旧包或版本不一致时不覆盖已有归档。
- 启动时或等待就绪期间发现异版运行时，显示所需版本、实际版本和处置方式，保留已有任务。
- 生产 Web 请求指向 loopback，CORS 预检仅接受 Tauri origin、允许的 HTTP 方法和必要 headers。
- `ark-agent`、`ark-plugin`、Provider、MCP 和现有 HTTP/SSE wire 契约无桌面实现分支。
- 回合终态在窗口失焦时投递系统级通知（Windows toast / macOS 横幅）：外壳只提供文本进文本出的
  `notify_session_event` 命令（`tauri-plugin-notification`），发送时机、去重与文案由渲染层决定；
  浏览器与通知被系统拒绝时静默回退到应用内 toast。
