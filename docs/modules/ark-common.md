# ark-common 模块设计

## 职责与边界

`ark-common` 提供所有 crate 可依赖的稳定基础：错误和 ID newtype、`Usage`、文本编码、
路径归一化及纯文本工具。它不依赖任何内部 crate。

- `ThreadId`、`TurnId`、`ItemId`、`ChildId`、`RunId`、`AttachmentId` 必须以 newtype 传递，禁止跨边界使用裸
  `String` 或 `Uuid`。
- `Usage` 是唯一用量结构；命中率只可由 provider 原生 `hit / (hit + miss)` 得出，字段不全时为 `None`。
  `merge` 采用严格可选值语义：任一实际样本缺少 hit 或 miss 时，聚合的
  `cache_hit_tokens`/`cache_miss_tokens` 同时置 `None`，命中率也为 `None`；不得把未知 miss
  当 0 或暴露部分计数器之和。空的 `Usage::default()` 仅是中性累加器，不算缺失样本。
  `duration_ms` 表示单次模型调用的实测墙钟耗时。只有全部实际样本都带耗时才求和；任一样本缺失即永久将
  该聚合标为 `None`，不能把部分和伪装成完整总耗时。
- `cache_hit_rate_approximate` 标记命中率来自推导出的 miss（`prompt - hit` 跨过含图片/音频的余数），
  展示层必须以"≈"呈现。该标志随 `merge` 粘性传播：聚合内含任一近似样本，总率即近似；缺计数样本
  将聚合计数与率置 `None` 时标志保留（未知优先于近似），为真才上 wire。
- 路径归一化的唯一实现为 `ark_common::path::normalize`；其它 crate 和前端不得复制逻辑。
- Windows `canonicalize` 产生的 verbatim 前缀由 `ark_common::path::strip_verbatim` 在归一化入口统一移除；盘符和 UNC 路径均以非 verbatim 形式参与比较。
- 文本写入必须 UTF-8 无 BOM，原子写入由 `write_text_atomic` 完成：临时文件使用 UUID 唯一名，
  写完同步文件后 rename，并同步父目录；任一步失败都不删除原文件。
- `encoding::incomplete_encoded_suffix` 是流式分块解码的边界判定宿主：只保留可能尚未完整的
  UTF-8/GB18030 尾字节，实际解码仍统一走 `decode`。
- `keyed_item_id(namespace)` 是稳定条目 ID 的唯一宿主（双 seed FNV-1a，强制 UUID v8/variant 位）。
  事件生产者、存储投影和旧日志回退都调用它，其他语言不得复制算法。
- `context::compaction_threshold` 是 provider 压缩阈值算术的唯一宿主：先以饱和减法预留
  `max_output_tokens`，再按 80% 计算，极小窗口至少返回 1。`ark-llm` 与 `ark-server` 手动压缩
  都调用它，不得在调用方复制比例公式。
- `context::DEFAULT_CONTEXT_WINDOW_TOKENS`（256K）是"provider 未声明窗口"兜底窗口的唯一宿主；
  `ark-llm` 以 `ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS` 再导出同一常量，任何调用方都不得重新写死
  256K 或自行用比例常量换算兜底阈值。
- `ArkErrorCode` 是错误码的唯一枚举，`http_status` 紧跟枚举定义，使得新增一个 code 时必须同时决定
  它的传输状态码，不可能只加变体不加状态：`ValidationError` 400、`Unauthorized` 401、`NotFound` 404、
  `Conflict` 409、`ModelRequestFailed` 502、`ToolExecutionFailed` 500、`RuntimeUnavailable` 503、
  `StoreFailure` 500、`NotImplemented` 501、`InternalError` 500。
- 附件生命周期新增三个变体：`MimeMismatch`（声明的 MIME 与实际字节矛盾，422）、`AttachmentInUse`
  （附件已被线程引用，删了就断可重放的授权，409）、`AttachmentNotAssociated`（回合引用了未关联到本线程
  的附件，404）。三个变体都经 ts-rs 导进 `web/src/generated/ArkErrorCode.ts`，web 侧为每个 code 提供
  `error.hint.<code>` 文案；新增 code 时两边必须同步。
- `process` 是进程树终止的唯一实现：`isolate` 在 spawn 前把子进程设为进程组组长，`ProcessTree`
  在 spawn 后接管该组，`kill_group` 一次信号杀掉整棵树，`kill_tree` 在组已退出时回退到调用方给的
  直接 kill。任何“取消/超时/drop 需要停掉一个会 fork 的子进程”的调用方都必须用它，不得只靠
  `start_kill` 或 `kill_on_drop`——那两者只杀直接子进程。该模块只用 `std::process` 与一次 OS 调用，
  不引入异步运行时，保持本 crate 不持 I/O、不持运行时的边界。

## 进程树终止策略

- Unix：`isolate` 设置 `process_group(0)`，使 `pgid == pid`，终止时 `killpg(SIGKILL)` 覆盖全部后代；
  `killpg` 因组已退出返回 `ESRCH` 时报告失败，由 `kill_tree` 回退 `start_kill`，避免取消路径卡在
  `wait`。顺序固定为“信号整组 → 等直接子进程 → `disarm`”，回收前保留 pid 即保留组 id。
- Windows：进程组无法被信号，改用 `taskkill /T /F /PID` 沿系统已记录的父子关系终止。Job Object
  更严格，但需要 `unsafe` FFI（`win32job`，或 `windows-sys` 加句柄管理）与“挂起 spawn → 加入 job →
  恢复”的顺序，`tokio::process` 不暴露该序列；`taskkill` 随受支持 Windows 版本自带，代价是每次取消
  多一个短生命周期进程。该路径当前无法在本仓 CI 环境验证，改动它时须显式说明未经实测。
- 已 `disarm` 的句柄不再在 drop 时发信号：子进程已回收，pid 可能被无关进程复用。

## 当前实现与注意事项

`encoding` 同时包含纯编解码函数和文件读写/原子替换助手。这与“跨 crate utils 应为纯函数”的
早期约束不完全一致；在未完成边界调整前，调用者可复用这些助手，但不得继续向本 crate 增加业务
存储逻辑（原拆分迁移审计建议 A-4，审计文件属临时产物未入库，结论以此处为准）。

`autonomy::Autonomy` 是自治权词表的唯一宿主（枚举、wire 字符串 `parse`/`as_str`、升级序
`rank`），`ark-config`（设置校验）、`ark-schedule`（任务归一化）、`ark-tool`（沙箱策略，根
re-export）与 `arkd`（子代理封顶）都从这里消费；任何一层不得再维护自己的字符串 match。它放
本 crate 而非 `ark-ports`：纯词汇表不应给最底层的配置 crate 传递 tokio 依赖。

`cancel::CancelReason` 是进程拥有的取消原因词表（用户中断 / 进程关闭 / 运行时重启），
`as_durable_str` 为事件日志中的稳定字符串，`from_durable` 做反分类（未知历史串一律不算进程原因）。
取消路径不得再写裸字符串常量；对原因做语义分支（如抑制自动续跑、用户文案）必须走本枚举。

## 待审计划：模型请求 ID

见 [token 消耗优化需求](../requirements/token-optimization.md)。计划新增 `ModelRequestId` newtype，作为
逻辑模型调用在 request started、retry、usage、失败与取消事件间的稳定关联键；HTTP retry 不创建新 id。
该类型尚未实现，也不替代现有 `TurnId` 或 `ItemId`。

## 验证

- `cargo test -p ark-common --test dependency_direction` 用 `cargo metadata --no-deps --format-version 1`
  检查整个工作区的普通依赖。测试读取[生产许可表](../../scripts/dependency-policy.json)，
  依赖方向见[整体架构](../rust-rewrite-design.md#5-当前依赖方向)。运行库不加载工程配置。
- ID 与 `Usage` 的 serde 往返测试。
- 路径归一化测试向量在原生与 WASM（实现后）构建中逐字一致。
- 原子写入测试必须检查无 BOM、失败隔离和替换行为。
- 进程树终止在 Unix 上真实派生孙进程（`sh -c 'sleep 30 & echo $! > …; wait'`）验证：只杀直接子进程时
  孙进程必须存活，`kill_group` 后必须退出；armed 句柄 drop 也必须杀掉孙进程；`kill_tree` 在组不存在时
  仍执行回退。Windows 分支只有编译覆盖，实际行为需在 Windows 上另行验证。

## 队列请求身份（当前实现）

TurnRequestId 是客户端为一次提交生成的 UUID，区别于服务端分配的 TurnId。

## 公网地址（当前实现）

is_public_ip 供网页抓取与应用来源读取共同判断 IP 是否可用于公网访问，拒绝本地、私网、文档、
保留与转换地址。工具层负责解析与传输策略。

## Code 工单（当前实现）

`process::default_shell_env` 是执行子进程时的最小环境白名单。通用命令工具和经授权的 Code 工单
验证共用这份值，调用方先清空父进程环境。
