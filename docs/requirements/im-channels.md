# IM 渠道接入（IM Channels）

> 状态:**已实现**(2026-11-02 设计定稿,五个阶段全部落地,离线可测部分;真实 Telegram/飞书/微信
> 平台端到端由发布验收承接,本机未执行)。设计节即实现语义,落地情况见文末。QQ、企业微信等
> 新渠道按同一扩展点后续另立项,不在本需求范围。

## 背景与目标

IM 接入让外部 IM 平台(飞书/Telegram/微信)的消息驱动一个 ark 会话回合,回复经平台 API
推回聊天:用户在 arkd 配置一个 IM 渠道(凭证+策略),对应平台上的私聊/群聊消息自动映射到
ark 会话线程并触发真实回合,助手回复推回 IM;渠道可启停、可增删,后续可扩展新平台。

设计取舍:

| 原型方案 | 本需求取舍 |
|---|---|
| 独立 GUI 进程承载平台 runtime | arkd 进程内 IM 服务:编排居 `ark-server` service 层,平台适配居新 crate `ark-im` |
| 经 HTTP 自调用建线程+回合 | 进程内复用 `start_turn` 全部校验路径(同定时任务先例) |
| `approvalPolicy:'auto'` + `disableUserInput` | 线程 runtime `autonomy=unattended` 覆盖(gate 永不等待不在场的人) |
| 飞书流式卡片(`feishu-streamer.ts`) | v1 整段回复;流式卡片为非目标 |
| IM↔桌面会话镜像(mirror coordinator) | 非目标,后续需求另立 |
| 斜杠命令全集(列表/绑定/切模型/定时任务检测) | 仅保留 `/new`(重置会话);其余非目标 |
| 飞书 OAuth 设备码注册 app | v1 用户在渠道表单手工填 appId/appSecret;设备码流为非目标 |
| 微信经 `@tencent-weixin/openclaw-weixin` npm 插件 | 原生实现 iLink bot 协议(长轮询+发送+二维码登录),npm 包仅作协议参照、不作运行时依赖;媒体 CDN 上传下载为非目标 |
| Telegram `net.fetch` 长轮询 | 原生 `getUpdates` 长轮询(零新增依赖,reqwest 已在 workspace) |
| 渠道/会话绑定存应用设置 JSON | 独立 `<root>/IM/im.json`(与渠道配置同域、需原子级联删除,不进 config 版本机制) |

## 范围

### 数据模型(wire 契约,ark-contract `im.rs`)

`ark-ports` 持有内部落盘类型 `ImChannel`，沿用现有 JSON。公开契约包含创建载荷
`CreateImChannelRequest`(服务端生成 `id`/`created_at`/`updated_at`)、合并语义更新载荷
`UpdateImChannelRequest`(每字段"提供即覆盖,缺省即保留";**密文字段为空串/缺省视为
保留原值**,与 provider 的 `api_key` 空值回填做法一致——否则只改标题的编辑表单会把
已存密钥清空)、读模型 `ImChannelView`。游标是服务端维护的落盘运行态,不进任何 wire
模型。

```text
ImChannelId      # newtype(string,与 ThreadId/AttachmentId 同风格);ImChannel.id、
                 # ImBinding.channel_id、InboundMessage.channel_id 统一用它
ImChannelKind    # telegram | feishu | weixin
ImCredentials    # 按 kind 判别的枚举(全量,仅写/落盘路径):
                 #   telegram { bot_token, bot_username? }
                 #   feishu   { app_id, app_secret, domain: feishu|lark }
                 #   weixin   { bot_token, base_url?, owner_user_id }   # owner 必填
ImCredentialsView # 脱敏读模型,不复用写 DTO(同 ProviderView 命名先例):
                 #   仅含非密字段(telegram.bot_username / feishu.app_id+domain /
                 #   weixin.base_url+owner_user_id)+ 各密文字段的 has_* 布尔
ImChannelPolicy {
  allowed_chat_ids: []     # 会话白名单。空白名单 = 不响应任何新会话,但向发起者回复
                           # 提示(附上其 chat_id,供用户复制进白名单;首次接入引导,
                           # 已绑定会话不受影响)。白名单非空时,名单外会话一律静默
                           # 丢弃(不提示——避免向任意第三方发消息)。
                           # weixin 渠道额外按 owner_user_id 过滤 sender。
  require_mention: bool    # 群聊必须 @bot 才响应;默认 true(serde default + 归一化
                           # 回退双保险)。v1 仅飞书群有群聊,Telegram v1 仅私聊。
                           # 飞书 is_mention 只匹配 bot/v3/info 的 open_id;提到其他
                           # 成员或 bot 身份未知时 fail closed
}
ImChannel {                  # 落盘与服务端内部形状;出现在 im.json,不出现在任何
  id, kind, title, enabled   # 请求体(kind 创建后不可变,凭证形状随 kind)
  credentials
  policy
  workspace?                 # 覆盖会话工作区;空 = 全局默认
  provider_id?, model?       # 覆盖;空 = 运行时默认
  autonomy?                  # 默认 unattended
  created_at, updated_at
}
CreateImChannelRequest {     # POST 载荷,不含 id/created_at/updated_at
  kind, title, enabled, credentials, policy,
  workspace?, provider_id?, model?, autonomy?
}                            # (与 CreateScheduleRequest 同构)
UpdateImChannelRequest {     # PATCH 合并语义,每个字段都是"提供即覆盖,缺省即保留";
  title?, enabled?,          # 不含 id/kind/created_at;credentials 密文字段空=保留
  credentials?, policy?, workspace?, provider_id?, model?, autonomy?
}
ImChannelView {              # 脱敏读模型(同 ImChannel 形状,credentials 换 View,
  ...同 ImChannel            # 不含游标等运行态);GET/PATCH 响应用它
  credentials: ImCredentialsView
}
ImChannelListItem {          # GET /v1/im/channels 列表项:渠道读模型 + 只读运行态
  channel: ImChannelView,
  runtime: ImChannelRuntime
}
ImChannelRuntime {           # 只读运行态,不落盘
  state: disabled|connecting|online|send_only|error
                             # send_only:飞书降级态(能发不能收),避免误显示 online
  last_error?, last_inbound_at?
}
ImBinding { channel_id: ImChannelId, chat_id, thread_id, updated_at }
ImSettings { enabled: false }# config.im,ReloadClass::Hot,总开关只门控连接不门控
                             # CRUD。默认 false 是刻意为之(与 schedules 相反):
                             # IM 渠道触发 unattended 回合在本机执行工具,需用户
                             # 主动开启,避免升级后自动连上已配置渠道
```

落盘记录类型 `ImChannelRecord { channel, cursor: Option<String> }`、`InboundMessage`、
`ImInboxId` 与 `ImInboxEntry` **居 `ark-ports`**(与 `ThreadMeta`/`ChildRunRecord` 先例同宿主:
`ImStore` 端口签名要命名它们;不登记 `ts_export`,不出现在 `web/src/generated`)。
`cursor` 为服务端入站游标(telegram update offset 等平台游标,统一以 `Option<String>`
落盘,offset 用十进制串),GET 不回传,客户端不可写。inbox 记录携带消息、批次最终
`next_cursor` 与 `queued` 状态,直到处理终态才删除。存储为每个持久化批次分配内部
`cursor_version`,只有不旧于该渠道已应用版本的提交才推进 cursor,防止旧 supervisor 或
旧 inbox 的延迟提交把游标回退;版本随 `im.json` 重启恢复,不进入 wire。渠道 PATCH 的
`replace_channel` 在同一写锁内只替换 channel 字段并保留当前 cursor，stale 读改写也不能回退。

- 渠道数上限 `MAX_IM_CHANNELS = 20`(常量居 ark-contract,与 schedules 常量同宿主);
  容量校验 `ensure_channel_capacity` 居 `ark-im`(同 `ark-schedule::ensure_capacity`
  先例),超限拒绝创建(`validation_error`)。微信登录自动建渠道路径同样经该校验,
  超限时登录失败并返回结构化错误,不创建第 21 个渠道。
- 凭证沿用 provider `api_key` 的 v1 简化:明文落盘 `<root>/IM/im.json`;读接口一律换
  `ImCredentialsView`(web 只写不回读)。迁 OS keyring 是全局后续事项,不在本需求。
- **安全默认**:渠道 `autonomy` 缺省 `unattended` 意味着 IM 触发的回合在本机无人值守执行
  工具;因此白名单默认拒绝(空 = 不放行新会话)与总开关默认关闭都是刻意的安全默认值,
  任何"配好凭证即对未知第三方开放工具执行"的组合都不允许出现。
- 归一化:标题截断、`allowed_chat_ids` 去重、凭证按 kind 校验必填(`owner_user_id` 缺失
  即无效);修复优先策略与 ark-schedule 一致,但**凭证缺失是结构化错误**(创建/启用无效
  凭证的渠道应被拒绝并提示,而不是静默起一个必然失败的长连接)。
- 落盘复用 wire 形状沿用 `schedules.json` 先例:`ark-contract` 承载的是形状与上限常量,
  不承载持久化行为;`im.json` 的读写行为居 `ark-store`。

### 会话映射与绑定

- 会话键:`(channel_id, chat_id)`;`chat_id` 为平台会话标识(Telegram chat id、飞书
  chat_id/open_id、微信 user_id)。绑定 `ImBinding` 持久化在 `im.json`,首条消息触发
  `create_thread` 后写入;线程丢失(404)时自动解绑重建。
- 线程标题取首条消息截断(上限 40 字符)。来源追溯经 `im.json` 绑定关系;线程权威记录
  (turn_started)不携带 IM 来源,v1 不做来源字段的契约扩展。线程 runtime 覆盖
  `autonomy`(渠道字段,缺省 `unattended`)、`workspace`/`provider_id`/`model`。
- **入站文本落为持久用户消息**:IM 消息必须走 `TurnSource::Im` 并经
  `TurnSource::text()` 映射为用户消息写进权威日志
  (历史回放、`/new` 语义、回合种子都依赖这一点);新增 `TurnSource` 变体时同步补齐
  该 match(阶段 1)。
- `/new` 命令:解绑当前线程并新建(下条消息触发建线),回复确认;未识别的 `/` 命令回复
  简短提示。

### 入站管线(ark-server `service/im.rs` 编排,平台无关)

1. **批量原子落盘**:适配器归一化一批平台消息后,由 `InboundSender` 经
   `ImStore::persist_inbound_batch` 在**一次原子 rewrite** 中全部追加为
   `queued=false` 的 inbox 记录;同步 store 调用经 `spawn_blocking` 执行,不阻塞 async executor,
   但仍按整批持久化、逐条 admission ack 的原顺序收敛;JoinError 映射为带渠道上下文的
   `RuntimeUnavailable`/`StoreFailure`。任一校验或写入失败不得部分可见,也不推进平台 cursor。
   空批次才直接 `advance_channel_cursor`(同样经 `spawn_blocking`)。
2. **过滤、命令与去重**:bot 自身消息、白名单外会话(空白名单按安全默认拒绝并提示;
   非空白名单外静默丢弃)、群聊未 @(`require_mention` 生效时)、weixin 非 owner sender、
   空文本一律终端丢弃;`/new` 与未知命令处理完后也终端丢弃。live 消息按每渠道有界
   LRU(`DEDUP_CAPACITY = 1024`)的 `(chat_id, message_id)` 去重,不同 chat 的同一
   message id 不得互相误杀。
3. **持久入队与 adapter ack**:普通消息先由 `queue_inbound` 在一次原子 rewrite 中写入
   `queued=true`、推进到批次最终 cursor 并保留记录,再放入内存 conversation queue,
   最后才向适配器发 admission ack。磁盘与内存没有跨介质原子事务,因此采用 write-ahead
   顺序而非“先改内存再落盘”:任何崩溃点都留下可重放记录,不会出现 cursor 已前进而消息
   只存在于已丢失的内存队列。提交或入队失败时 withhold adapter ack。
4. **重启/重连重放**:新 transport 启动前按插入顺序重放 pending 与 queued 记录。重放
   按 `ImInboxId` 跳过仍由 live queue/处理任务持有的同一记录,避免 reconnect 重复执行;
   对不在内存中的同一 durable id 绕过平台去重,避免旧 dedup 缓存把 queued 记录误判为
   新重复消息。另一 durable id 若指向同一活跃平台消息,先原子删除重复记录再 ack;
   transport 失败时先 admit/ack 已落盘的缓冲 delivery,再发布失败运行态。重放遇到满队列
   时保留记录并在当前 supervisor 内等待容量,不回复 busy 或删除;transport 要等该条
   重放完成入队后才启动,以维持同一会话的重放顺序。
5. **会话映射与建线**:见上节。
6. **派发**:每 conversation 串行——该会话已有回合在跑时入队(每会话队列上限 4)。新
   live 消息溢出回复 busy 后终端丢弃;durable replay 溢出只保留并在容量释放后由
   本次运行继续入队。队列不阻塞同渠道其它
   会话(一个回合可跑数分钟)。队列只串行化 IM 自己派发的回合;桌面端正在该线程跑回合时
   `start_observed` 返回 `Conflict`(409),此时按 `IM_BUSY_RETRY_SECS = 30` 有界重试
   (至多 5 次),耗尽后回复 busy 提示——队列与 `state.turns` 的关系是"队列消解 IM 侧
   并发,registry 是唯一冲突仲裁"。
7. **回合与完成 ack**:`start_observed(thread, TurnSource::Im)`;文本超
   `MAX_TURN_TEXT_BYTES` 时截断到上限。只有回合到达终态才 `ack_inbound` 删除 inbox
   记录;建线、订阅或启动失败、shutdown 中断、等待超时均保留供后续重放。不持有
   `workspace_gate` 做任何长耗时动作(红线 §7.5)。

该协议提供**至少一次**投递:处理完成但 ack 前崩溃可能重复执行回合;不再有旧的“每
10 条或 30 秒节流游标、最多重放 10 条”限制。

### 传输不可用（当前实现）

受管 HTTP 客户端构造失败时，本地渠道编辑、查询和其他服务仍可使用，不通过默认客户端发起外连。
启用且凭据齐全的渠道显示传输错误，凭据验证与扫码登录明确报告不可用。待处理消息保留在收件箱，
下次正常启动按原有重放规则处理。

### 回复路径

- **先订阅后发起**:`store.subscribe(thread_id, since_seq=当前水位)`(与 SSE 复用同一
  `SessionStore::subscribe` 临界区,不开第二个订阅入口;`AppState` 不新增 events 句柄),
  拿到水位后再 `start_turn`;事件一律按 `turn_id` 过滤,避免把上一回合的 assistant 文本
  累积进本次回复(红线 §7.6 不用 `since_seq=0` 重放)。
- 服务先订阅，再接收该回合独立完成通知。订阅断开仍可等待通知，通知丢失时按线程和回合查询一次
  持久生命周期，最多等待 5 秒。未确认结果时不删除 inbox。注册表最近 8 条终态的淘汰不影响等待。
  已确认完成但回复正文读取失败时，向用户提示查看会话并确认收件，避免重新执行已完成的工具操作。
- 订阅**仅用于探测终态**;最终回复文本在终态事件到达后取**权威投影**——按本回合
  `turn_id` 过滤的最后一条非空 assistant 文本;本回合无 assistant 文本(失败/中止)时
  按终态分支发失败/中止提示,**不回退到历史回合文本**(投影保证 lag 时回复仍完整,
  turn_id 过滤保证不会把上一回合的答案发给用户)。
- **超时解耦**:回合超过 `IM_ACK_SECS = 120` 未完成先发 ack("正在处理…"),后台继续
  等待至多 `IM_MAX_WAIT_SECS = 1800`,超时提示“回合仍在后台运行”并放弃等待(回合本身
  继续跑到终态,结果留在会话线程里)。此时消息处理尚未完成,inbox 记录不得 ack 删除。
- 发送按平台上限分块(Telegram 4096 字符等);发送失败降级为截断纯文本,再失败记录
  `runtime.last_error`。
- v1 不回传工具过程/推理内容,只回传最终 assistant 文本。

### HTTP API(ark-server)

- `GET /v1/im/channels` 列表(`ImChannelListItem[]`,凭证脱敏,不含游标);
  `POST /v1/im/channels` 创建(载荷 `CreateImChannelRequest`,响应 `ImChannelView`);
  `PATCH /v1/im/channels/{id}` 更新(载荷 `UpdateImChannelRequest`,合并语义,响应
  `ImChannelView`);`DELETE /v1/im/channels/{id}` 删除——删除即解绑并释放 transport;
  在途回合不中断,其回复因发送目标消失而丢弃并记 `last_error` 一次(回合终态语义
  不受影响)。
- `POST /v1/im/channels/{id}/verify` 校验凭证(Telegram `getMe`、飞书取
  tenant_access_token、微信校验 token 拉取一次更新),返回平台身份描述或结构化错误。
- `GET /v1/im/bindings` 绑定列表(按 `channel_id` 过滤,只读)。
- 微信二维码登录编排(阶段 4):`POST /v1/im/weixin/login/start` 返回二维码内容,
  `GET /v1/im/weixin/login/wait` 轮询登录状态;登录成功后由**后端直接创建渠道**(经
  `ensure_channel_capacity`,超限即登录失败)——title 取平台身份昵称、policy/autonomy
  取默认值、`enabled=false`(用户编辑后启用),返回新建的 `ImChannelView`。不先建空渠道
  (凭证缺失是结构化错误),也不让凭证经前端中转。登录流由 arkd 装配的独立对象持有
  (**不依赖已解析凭证**——凭证恰恰是登录的产物),`LoginSession` 是进程内短生命周期
  状态(10 分钟过期、同时至多 1 个登录会话),不落盘。
- 全部经 wire DTO 生成前端类型(`ts_export`);错误复用 `ArkErrorCode` 语义
  (不存在 404、超限 `validation_error`/400;回合冲突 409 不外露——IM 侧按上节重试
  消化)。

### 配置(web 设置页)

- 设置页新增「IM 接入」section:渠道列表(平台、标题、启停、连接状态、最近错误)、
  新建/编辑表单(按平台渲染凭证与策略字段;密文字段不回显,空=保留原值)、校验按钮、
  绑定列表(只读,可打开对应线程)、微信二维码登录对话框(登录成功后展示新建渠道并
  进入编辑)。
- 总开关 `im.enabled`(默认关)关闭时所有渠道断开,列表可查看可编辑,但不建立连接
  (同 schedules 先例)。
- 全部文案走 `web/src/shared/i18n/` 消息键与中英文资源。

## 模块落位

| 职责 | 宿主 | 依据 |
|---|---|---|
| 渠道/绑定/凭据/策略 wire DTO + ts_export | `ark-contract`(`im.rs`) | Rust 类型是 wire 唯一真源 |
| `ImStore` 端口(trait,**同步**,与 `ScheduleStore` 同性质:整份文档一次进程内锁临界区读写,锁内不做网络 IO)与 `ImChannelRecord`/`InboundMessage`/`ImInboxEntry`/`ImInboxId` 落盘类型(不登记 ts_export) | `ark-ports` | 端口签名要命名落盘记录(同 `ThreadMeta` 先例);实现由组合根注入,编排不认识文件系统 |
| `ImFileStore`(`im.json`,Mutex 串行 + copy-on-write + tmp+rename 原子写) | `ark-store` | 与 ScheduleFileStore 同模式;批量落盘、queued+cursor、ack 均为单次原子状态转换 |
| 归一化消息模型的转出、`ImTransport` trait、`InboundSender` durable delivery 边界、三平台适配器、去重/分块/命令纯函数、容量校验 | `ark-im` | 长连接网络 IO 无法进插件(无 WS/监听能力),也不能进 `ark-server`(它会反向依赖适配器实现) |
| 入站编排、绑定、回合驱动、回复订阅、HTTP 路由 | `ark-server`(`service/im.rs` 等) | 与 scheduler 同层,复用 `start_turn`/`SessionStore::subscribe`/gate 语义 |
| 装配(构建适配器与登录流对象、注入经治理的 HTTP client、注册路由、连接循环启动、shutdown 挂钩) | `apps/arkd` | 唯一组合根;适配器与登录流的 `reqwest::Client` 由组合根经 `ark_http::transport_client`(同一 `HttpPolicy` 的代理/TLS 设置)构造注入,IM 不自建裸 client |
| 管理界面 | `web` 设置页 | 只消费生成契约 |

依赖方向新增:`ark-im → ark-common, ark-contract, ark-ports`;`ark-server → ark-im`;
其余不变,无循环。控制原语(`CancelToken`)取自 `ark-ports::exec`,不经 `ark-agent`;
出站 HTTP 治理沿用 ark-http 先例(模型与目录流量同款),`ark-im` 不引入第二条出站通道。

### 文档同步清单(随对应阶段一并提交,不得只改代码)

| 阶段 | 需同步更新的文档 |
|---|---|
| 阶段 1 | `docs/modules/ark-contract.md`(im.rs 与根类型登记)、`docs/modules/ark-ports.md`(ImStore 端口与 `ImChannelRecord` 端口类型,后者不登记 ts_export)、`docs/modules/ark-store.md`(ImFileStore)、`docs/modules/ark-config.md`(config.im 段) |
| 阶段 2 | `docs/modules/ark-server.md`(service/im.rs 与路由)、`docs/modules/arkd.md`(装配与 shutdown 挂钩)、`docs/rust-rewrite-design.md` §5 依赖表(ark-im 行、ark-server 行)、本文状态与落地情况、`docs/modules/ark-im.md` 状态 |
| 阶段 3/4 | 本文与 `docs/modules/ark-im.md` 的平台小节(落地偏差如实回填) |
| 阶段 5 | `docs/modules/web.md`(设置页 section) |

## 非目标(后续需求另立项)

- QQ、企业微信、Slack、WhatsApp 等新渠道(扩展点已预留:`ImChannelKind` + `ImTransport`
  实现 + ark-contract 凭证枚举分支)。
- 飞书流式卡片、入站/出站媒体文件(图片/文件经 `AttachmentStore` 接线)、语音。
- IM↔桌面会话镜像、斜杠命令全集、飞书 OAuth 设备码注册、定时任务自然语言检测。
- turn_started 携带 IM 来源的契约扩展。
- 多 agentProfile/人设 prompt;凭证 OS keyring;im.json 多写进程协调(单写进程红线不变)。

## 验收

- 单元:ark-im 归一化/分块/`(chat_id, message_id)` 去重 LRU 有界/飞书 bot `open_id`
  提及判定/批次持久化失败不部分落盘/命令解析/凭证按 kind 必填校验/容量校验;
  ark-server 假 transport 下入站→白名单(空提示/非空静默)/去重/队列→绑定→
  `start_observed`→终态→按 turn_id 投影取文本→`send_text` 回发全链路(含失败/中止回合
  的终态提示分支),pending/queued 重启重放、处理中不 ack、同一 inbox id 幂等重放、
  同一活跃平台消息的不同 durable id 去重、transport 失败先 drain 已持久 delivery、
  live 队列满删除而 durable replay 队列满保留并等待容量后继续处理、409 有界重试、超时保留分支,
  渠道 CRUD/上限/verify 路由,`TurnSource::text()` 对 `TurnSource::Im` 的用户消息映射;
  ark-store 覆盖批量原子落盘、原子 rewrite 失败不暴露半提交、queued+cursor 同写、
  stale replace 不回退 cursor 且返回完整记录、乱序提交与重启后 cursor 不回退、ack/discard 与
  重开恢复；ark-im 覆盖大 inbox 持久化期间 async executor 仍响应及 JoinError 上下文映射。
- 契约:`cargo test -p ark-contract --lib ts_export` 后 `web/src/generated` 零 diff。
- 质量:`cargo fmt --check`、`cargo check`、`cargo clippy -D warnings`(受影响包),
  `cargo test --workspace --exclude ark-desktop`;`dependency_direction.rs` 含 ark-im 新行。
- 端到端(发布验收):真实 Telegram bot 私聊发消息→自动建线完成回合→回复送达;渠道停用
  后不再响应;重启后绑定、游标与未完成 inbox 恢复,queue 后崩溃不丢消息,重复执行符合
  至少一次语义;阶段 3/4 各自的降级判定验收(飞书长连接不可用时按预设标准切
  `send_only` 或移出范围;微信协议受阻时按退出条件处理)。

## 实施阶段

1. **阶段 1(契约与存储)**:`ark-contract/im.rs`(含 `ImChannelId` newtype、Create/Update
   载荷对与 View 读模型)+ ts_export 根类型登记;`ark-ports::ImStore`(同步端口)+
   `ImChannelRecord`(端口类型,不登记 ts_export);`ark-store::ImFileStore`;
   `TurnSource::Im` 变体 + `TurnSource::text()` 映射;`config.im` 热更新段(触点:
   `ark-contract/src/config.rs` 的 `ImSettings`/`ConfigPatch.im`/`RuntimeConfigView.im`,
   `ark-config` 的 `classify.rs`/`diagnostics.rs`/`snapshot.rs`,参照 schedules 四处
   落点)。同步文档清单第 1 行。
2. **阶段 2(编排与 Telegram)**:`ark-im` 域模型 + `ImTransport` + Telegram 适配器
   (HTTP client 由组合根经 `ark_http::transport_client` 注入,长轮询以
   `client_timeout=None` 构造、单请求超时由适配器按平台轮询窗口自行设界);
   `ark-server` 入站编排/回复路径/HTTP 路由;arkd 装配;dependency_direction 表更新。
   同步文档清单第 2 行。
3. **阶段 3(飞书)**:WebSocket 长连接适配器(官方长连接协议自实现,tokio-tungstenite,
   TLS 启用 `rustls-tls-webpki-roots`,与 reqwest 的 rustls 同栈)。降级判定:协议细节
   受阻且短期内不可解时,渠道进入 `send_only`(仅保留 REST 发送、入站暂不支持)并如实
   回填文档——webhook 入站需要公网回调入口,arkd 是 loopback 边界,不作为降级目标
   (未来若提供带签名校验与 challenge 握手的回调入口,另立项)。
4. **阶段 4(微信)**:iLink bot 协议长轮询适配器 + 二维码登录编排(`ImLoginFlow`,
   同样注入经治理的 client)。
   退出条件:协议逆向不可行或鉴权不稳定时,微信移出 v1 范围、更新非目标并回填文档。
5. **阶段 5(管理界面)**:设置页 section + i18n。同步文档清单第 5 行。

## 落地情况

阶段 1(契约与存储)已实现:`ark-contract/im.rs`(含读/写模型分离、`UpdateImChannelRequest`
合并语义、凭证空值保留规则)与 ts_export 根类型登记;`ark-ports::ImStore`(同步端口)+
`ImChannelRecord`(不登记 ts_export);`ark-store::ImFileStore`(原子写、损坏恢复、渠道删除
级联绑定);`TurnSource::Im` 变体与 `start_observed`/`TurnSource::text()` 映射;`config.im`
热更新段(contract `ImSettings`/`ConfigPatch.im`/`RuntimeConfigView.im` + ark-config 的
classify/diagnostics/snapshot 落点,默认关)。

阶段 2(编排与 Telegram)已实现:`ark-im` crate(归一化消息模型、`ImTransport` trait、
create/update 载荷归一化、去重 LRU、分块、命令解析、容量校验、`build_transport` 工厂,
13 个初始单测)与 Telegram 适配器(getUpdates 长轮询、指数退避、HTML 转义与纯文本降级、
durable admission、`is_self`);`ark-server` 的 `service/im.rs`(sync 对账/渠道启停/
inbox 启动重放)与 `service/im_inbound.rs`(白名单空提示/非空静默、@提及、weixin owner、
`(chat_id, message_id)` 去重、每会话串行队列、`TurnSource::Im` 回合、订阅探测终态 +
本回合完成通知与持久终态兜底、按 turn_id 投影取回复、超时保留、busy 有界重试);HTTP 路由
`/v1/im/channels`(CRUD/verify)与 `/v1/im/bindings`;
arkd 装配(`ImFileStore` + 经治理的 transport client + `im.spawn`,仅随 serve 启动)。
测试:ark-server 173 用例(含 7 个 IM 编排集成测试)、ark-im 13 用例;依赖方向表已含
`ark-im` 行;文档同步清单第 1、2 行均已回填。

阶段 3(飞书)已实现:`ark-im/src/feishu.rs` WebSocket 长连接,协议自官方
`@larksuiteoapi/node-sdk`(官方 Node SDK)原生提取:`POST /callback/ws/endpoint`
拉取签名 URL 与 PingInterval 等客户端配置、pbbp2.Frame protobuf 帧手写编解码(SeqID/
LogID/service/method/headers/payload 九字段)、ping/pong 心跳、事件按 message_id/sum/seq
分片重组(10s TTL)、echo ack 回帧(`{"code":200}` base64);REST 侧 tenant_access_token
缓存刷新、`im/v1/messages` 文本发送(按 kind 上限分块)、`bot/v3/info` 身份与 `is_self`。
群聊 `is_mention` 只匹配 `mentions[].id.open_id` 与 `bot/v3/info` 返回的 bot `open_id`,
提到其他成员或身份未知时 fail closed;`require_mention` 策略在编排层生效。echo 在
durable admission 成功后确认。降级判定未触发:协议完整提取,无需 `send_only`。飞书无
平台重放游标(网关在带内 ack,重投递由网关重试窗口与 durable inbox/去重集合兜底)。

阶段 4(微信)已实现:`ark-im/src/weixin.rs` iLink bot 协议原生实现(参照
`@tencent-weixin/openclaw-weixin` 2.4.3,不引 Node 依赖):
`getupdates` 长轮询(一批 `msgs` 原子写入 durable inbox,server admission 确认后才持久化
并推进 `get_updates_buf`)、`message_type==2` 自过滤、TEXT/VOICE 文本提取、`context_token`
按发送者缓存在进程内(主动推送凭据,不随 inbox 持久化)、`sendmessage`
(BOT/FINISH/TEXT,分块)、`ret`/`errcode` 业务错误检查、连续失败退避(2s/30s)。二维码登录
`WeixinLoginFlow`(`get_bot_qrcode` + `get_qrcode_status` 状态机 wait/scaned/expired/
confirmed;`need_verifycode`/`verify_code_blocked` 显式失败):HTTP 路由
`POST /v1/im/weixin/login/start` 与 `GET /v1/im/weixin/login/wait`;确认后由后端直接创建
渠道(经容量校验,title 取 owner id,`enabled=false` 凭证不落前端),wire 新增
`ImWeixinLoginStatus`/`StartResponse`/`WaitResponse`。`ImLoginFlow` trait 改为
async-trait(`start` 需网络 IO)。3 个单测(文本提取、业务错误、confirmed 映射)。
退出条件未触发:协议完整可用。

阶段 5(管理界面)已实现:设置页新增「IM 接入」section——渠道列表(平台/标题/启停/
连接状态/最近错误/校验身份/绑定列表可打开线程)、新建编辑表单(按平台渲染凭证与策略,
密文不回显、空白=保留)、微信扫码对话框(取码→2s 轮询→确认后展示新建渠道)、总开关
`im.enabled`(默认关,只门控连接)。API client `im-api.ts`、hook `use-im.ts`、表单映射
`im-form.ts`(凭证变更检测:非空密文即变更,空白密文保留原值,非密字段直接比对;4 个
单测);i18n 新增 `settings-im` 目录(中英双语文案,导航与 settings-navigation 测试同步)。
web 142 用例全绿,typecheck 与硬规则(当时单文件上限 400 行,ImSection 拆分为
ImChannelForm/WeixinLoginDialog;上限后放宽至 1000 行)通过。

至此五个阶段全部落地。真实平台端到端(真实 Telegram bot/飞书应用/微信扫码)属发布验收,
本机未执行。

**2026-11-03 补强(扫码渲染)**:微信扫码对话框此前把 `qr_content` 当纯文本放进 `<code>`,
用户看到的是登录 URL 字符串而非可扫的二维码(实测 `get_bot_qrcode` 返回的
`qrcode_img_content`/`qrcodeUrl` 是 `https://liteapp.weixin.qq.com/q/...` 形态的登录
链接)。渲染策略采用双路径:`data:image/` 前缀直接以 `<img>` 展示,其余内容用
`qrcode.react` 编码为二维码(白底容器保证深色主题下可扫);新增 3 个对话框渲染单测。
依赖变更:web `dependencies` 新增 `qrcode.react@^4.2.0`(无传递
依赖,约 10KB gzip 量级进主 chunk)。

**durable inbox 审计补强(P2-19/P2-20/P2-21)**:飞书群聊提及改为匹配 bot `open_id`;
Telegram 去重键改为 `(chat_id, message_id)`;Telegram/微信统一经 `InboundSender` 批量
原子落盘,server 以 queued+cursor 单写确认入队,处理终态才 ack。回归测试覆盖批次失败
不部分落盘、queued/pending 重启重放、处理中保留、同一 inbox id 幂等重放,以及满队列
不丢弃 durable replay 且容量释放后无需重启即可继续处理;存储按持久化批次版本阻止
乱序提交回退 cursor。已知边界:微信 `context_token` 仍是进程内状态,durable inbox
保证入站不丢,不保证重启后主动回复一定具备平台上下文。

