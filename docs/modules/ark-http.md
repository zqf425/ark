# ark-http 模块设计

## 职责与边界

`ark-http` 是唯一的出站 HTTP 基础能力，实现 `HttpCapability`。插件和 provider 不得自行创建
未受治理的客户端；所有外部请求经本模块应用 allowlist、凭据注入、超时、重试、限流、脱敏与追踪。

## 安全与隔离

- 请求按 `plugin_id + host` 校验 manifest allowlist、限流与重试；熔断属计划能力，当前未实现，
  不得宣称已交付。
- `Authorization`、`Host` 与受保护 User-Agent 只能由宿主设置，插件仅引用 `CredentialRef`，不能读取
  明文。trace 头的**值**允许插件合法 pass-through（`accept_or_mint` 采纳有效 `x-ark-trace-id`），
  但线上写入该头只由宿主完成。
- 重定向必须逐跳重新校验目标；日志只保留脱敏 URL、凭据标签和哈希前缀。
- 不同插件的请求身份、配额与诊断相互隔离。
- 用户明确要求卸载并清除数据时，插件宿主调用 `CredentialVault::clear_owner`，仅删除
  `owner` 与插件 ID 完全相同的内存凭据。撤销 HTTP 出站授权与清除凭据分别执行，
  默认保留数据的卸载同样撤回出站授权。
- 不受限制的 allowlist 只能经 `HostAllowlist::allow_all` +
  `EgressRegistry::register_grant` 由组合根为运行时自有出口（`ark.builtin.web`）构造；
  `parse` 永远拒绝裸 `*`，因此插件清单不可能声明全放行。
- 运行时自有出口的 SSRF 防线（拒绝私网/loopback 目标）由调用方工具层实现，本模块保持
  字符串 allowlist 语义不变。

## 验证

覆盖 allowlist/通配符、保留头覆盖、重定向越界、凭据归属、重试幂等性、限流与敏感字段脱敏。

## 公开来源读取（当前实现）

HttpBus.read_public_source 仅服务于经宿主授权的来源，要求有效插件登记，复用限流和响应上限机制。
不变更插件普通出口的名单，不使用凭据或自定义请求头。只接受 HTTPS 默认端口，最多四跳，
每跳检查全部解析地址并固定到本次连接。返回最终地址供宿主解析相对链接。显式转发代理无法验证最终 DNS 时拒绝请求。
总耗时最多 15 秒，单份来源最多 2 MiB，拒绝含 NUL 的正文。错误不含原始 URL 和响应正文。

## GitHub 插件中心（当前实现）

仅宿主的 `HttpBus::repository_bytes` 可读取 `raw.githubusercontent.com` 和 `api.github.com`。
仅 HTTPS 默认端口，无 URL 凭据、不跟随重定向，使用公共客户端、独立限流身份和有界二进制读取。
请求携带 GitHub 原始文件 Accept 类型，单次超时最多 25 秒，外部错误不回显请求或正文。
