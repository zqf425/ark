# ark-skills 模块设计

## 职责与边界

`ark-skills` 负责发现 `SKILL.md`、解析 front matter、预算、触发激活和渲染 catalog。它把扫描结果
放在可共享快照中；单个目录或文件无效时返回 warning/诊断，不能使服务进程失败。

快照不是进程启动时的冻结视图：`GET /v1/skills` 与 `GET /v1/threads/{id}/skills` 在读取前重扫
技能根，因此运行中新建的技能目录无需显式 refresh 即可列出，也不会对已存在的根残留
`skill root does not exist` 这类过期文案。技能根通常很小，逐次重扫的代价低于跟踪文件系统变化，
也不引入 watcher。`POST /v1/threads/{id}/skills/refresh` 仍保留为显式重扫入口；逐回合的
`resolve_for_turn` 只读当前快照，不触发重扫，因此不会把回合阻塞在扫描后面。

Skill 是提示词和工具使用说明资产，不是第二个 agent 或任意代码执行通道。激活结果通过端口和契约
提供给回合构建；路径扩展、长度和数量都受 `SkillsConfig` 约束。

生产组合根把 `RuntimePaths.skills`（默认 `<root>/skills`，即 `~/.arkd/skills`）作为第一个全局
扫描根，共享约定根 `~/.agents/skills` 紧随其后（两者都来自 `ark_skills::default_roots()`，
在目录不存在时静默跳过、不产生 warning），而不是在 crate 内重新推导 home；配置中的
`extra_dirs` 和工作区相对目录继续按既有顺序追加。`SkillsConfig::default()` 的 roots 与该
共享辅助函数一致，非组合根场景（嵌入方）拿到同样的默认目录集合。

技能发现配置（`config.json` 的 `skills` 段，Hot 类）：`enabled` 总开关（关闭时所有
skills 视图为空）与 `extra_dirs` 额外扫描根（绝对路径或 `~` 前缀，最多 16 个），
以及 `excluded_dirs` 移除的默认扫描目录。排除项按展开和规范化后的路径作用于全局与工作区
扫描根。移除工作区下的默认路径不影响其他工作区的同名目录。移除或恢复只改变扫描集合，
不删除目录与文件。线程显式追加的根保持独立。诊断的 `root_aliases` 将配置拼写映射到实际路径，
设置页据此移除对应的原始配置。组合根注入的是一个读取 live config snapshot 的
`ConfigSource` 闭包，运行时每次扫描/解析都重读配置，因此 patch 保存后在下一次重扫即生效，
无需重启进程。另外 `POST /v1/runtime/config` 在 `changed` 含 `skills` 时会主动调用
`skills.reload()`：`resolve_for_turn` 只读快照不重扫，没有这次主动重载，`enabled` 关→开会留下一
个陈旧空快照窗口。

用户显式提及 skill 的 id 或 name 会触发自动激活，即使其 front matter 未声明其它触发器；其余命令、
文本模式和文件类型触发保持既有优先级和评分口径。

组合根的 `load_skill` 工具按 id 从当前扫描快照返回完整指令正文。注入头部与 `load_skill` 返回都带
`Skill directory:`（即该 skill 包的磁盘 root），由运行时主动告知目录，模型无需猜测正文中的
`<SKILL_DIR>/scripts/...` 这类相对引用；未命中时仍返回可恢复错误及当前可用 id。

## 验证

覆盖无效 front matter、重复 slug、目录不可读、超预算裁剪、触发优先级、运行中新建技能目录的
可见性和诊断脱敏。
