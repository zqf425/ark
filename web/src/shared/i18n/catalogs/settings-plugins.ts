/**
 * Settings -> Plugins & capabilities: the runtime diagnostics (capabilities,
 * plugin host report, built-in tool catalog) plus the enable flow for plugins
 * that declare a `provision` section.
 */
export const SETTINGS_PLUGINS_MESSAGES = {
  'settings.plugins.capabilities.title': ['运行时能力', 'Runtime capabilities'],
  'settings.plugins.capabilities.desc': ['当前构建实际提供的能力；页面与面板按所需能力过滤。', 'Capabilities this build actually provides; pages and panels are filtered by them.'],
  'settings.plugins.capabilityCatalog': ['注册页面 {pages} 个，面板 {panels} 个。', '{pages} page(s) and {panels} panel(s) registered.'],

  'settings.plugins.title': ['插件', 'Plugins'],
  'settings.plugins.desc': ['打开应用，或展开插件查看工具、升级、重载、停用和卸载。', 'Open an app or expand a plugin to inspect its tools, upgrade, reload, deactivate or uninstall it.'],
  'settings.plugins.loadFailed': ['读取失败', 'Failed to load'],
  'settings.plugins.empty': ['当前没有已加载插件。', 'No plugins are loaded.'],
  'settings.plugins.brokenTitle': ['存在加载异常的插件', 'Some plugins failed to load'],
  'settings.plugins.brokenBody': ['register 失败：{failed}；因依赖缺失跳过：{skipped}。', 'Register failed: {failed}. Skipped for missing dependencies: {skipped}.'],
  'settings.plugins.contributions': ['页面 {pages} · 面板 {panels} · 工具 {tools}', 'Pages {pages} · panels {panels} · tools {tools}'],

  'settings.plugins.tools.title': ['工具目录', 'Tool catalog'],
  'settings.plugins.tools.desc': ['展开工具，查看当前注册的参数定义。', 'Expand a tool to inspect its registered parameters.'],
  'settings.plugins.toolsCount': ['共 {count} 个工具（注册表版本 {version}）。', '{count} tools (registry version {version}).'],

  'settings.plugins.provision.desc': ['声明了 provision 段的插件可在此启用：自动检测本机安装；未安装时经你确认后安装；成功后注册其 MCP 服务。未启用前插件不可用。', 'Plugins declaring a provision section can be enabled here: the host detects the local install, installs behind your consent, then registers their MCP server. The plugin stays unusable until enabled.'],
  'settings.plugins.provision.state.disabled': ['未启用', 'Disabled'],
  'settings.plugins.provision.state.enabled': ['已启用', 'Enabled'],
  'settings.plugins.provision.state.needs_install': ['未安装', 'Not installed'],
  'settings.plugins.provision.state.failed': ['启用失败', 'Failed'],
  'settings.plugins.provision.enable': ['启用', 'Enable'],
  'settings.plugins.provision.installAndEnable': ['未检测到本机安装，点击安装并启用', 'Not found locally — click to install and enable'],
  'settings.plugins.provision.retry': ['重试', 'Retry'],
  'settings.plugins.provision.busy': ['处理中…', 'Working…'],

  'settings.plugins.install.title': ['安装插件', 'Install a plugin'],
  'settings.plugins.install.desc': [
    '安装后立即生效。可用的应用页面会出现在顶栏「应用」和命令面板中。请只安装来自可信来源的插件。',
    'Installation takes effect immediately. Available app pages appear in Apps and the command palette. Only install plugins from trusted sources.'
  ],
  'settings.plugins.install.path': [
    '插件目录是 arkd 启动日志中 “loaded local plugins” 一行记录的 root；本版本没有通过 API 暴露它。',
    'The plugin directory is the root printed on the “loaded local plugins” startup log line; this build does not expose it through the API.'
  ],
  'settings.plugins.install.required': [
    '每个插件是一个目录，至少包含 plugin.json（id、version、kind；工具在 mcp.expose 声明）。',
    'Each plugin is a directory containing at least plugin.json (id, version, kind; tools are declared in mcp.expose).'
  ],
  'settings.plugins.install.pathPlaceholder': [
    '插件目录的绝对路径',
    'Absolute path of the plugin directory'
  ],
  'settings.plugins.install.action': ['安装', 'Install'],
  'settings.plugins.install.busy': ['安装中…', 'Installing…'],
  'settings.plugins.install.done': ['已安装插件 {id}。', 'Installed plugin {id}.'],
  'settings.plugins.install.failed': ['安装失败', 'Install failed'],
  'settings.plugins.install.noPath': ['请先填写插件目录。', 'Enter a plugin directory first.'],
  'settings.plugins.install.exists': [
    '已安装同 ID 的插件。请在下方对应插件卡片中选择「升级」，再选择新包目录。',
    'This plugin ID is already installed. Choose Upgrade on its card below and select the new package folder.'
  ],
  'settings.plugins.install.browse': ['选择目录', 'Choose folder'],
  'settings.plugins.action.open': ['打开 {title}', 'Open {title}'],
  'settings.plugins.action.upgrade': ['升级', 'Upgrade'],
  'settings.plugins.upgrade.choose': ['更新插件 {id}', 'Update {id}'],
  'settings.plugins.upgrade.path': ['新插件包目录', 'New package folder'],
  'settings.plugins.upgrade.hint': [
    '选择同一插件的新包目录。先检查版本和权限，确认后才会替换已安装的文件。',
    'Select a package for the same plugin. Review its version and permissions before replacing the installed files.'
  ],
  'settings.plugins.upgrade.preview': ['检查新包', 'Review package'],
  'settings.plugins.upgrade.previewFailed': ['无法检查新包', 'Could not inspect package'],
  'settings.plugins.upgrade.confirm': ['确认升级', 'Confirm upgrade'],
  'settings.plugins.reinstall.confirm': ['确认同版本重装', 'Confirm reinstall'],
  'settings.plugins.downgrade.confirm': ['确认降级', 'Confirm downgrade'],
  'settings.plugins.upgrade.done': ['已将 {id} 升级至 {version}。', 'Upgraded {id} to {version}.'],
  'settings.plugins.reinstall.done': ['已重新安装 {id} {version}。', 'Reinstalled {id} {version}.'],
  'settings.plugins.downgrade.done': ['已将 {id} 降级至 {version}。', 'Downgraded {id} to {version}.'],
  'settings.plugins.upgrade.current': ['已安装版本', 'Installed version'],
  'settings.plugins.upgrade.target': ['目标版本', 'Target version'],
  'settings.plugins.upgrade.added': ['新增权限', 'Added permissions'],
  'settings.plugins.upgrade.removed': ['移除权限', 'Removed permissions'],
  'settings.plugins.grant.page': ['添加应用页面', 'Add an app page'],
  'settings.plugins.grant.panel': ['添加界面面板', 'Add a panel'],
  'settings.plugins.grant.tool': ['注册工具', 'Register tools'],
  'settings.plugins.grant.capability': ['注册平台能力', 'Register a platform capability'],
  'settings.plugins.grant.action': ['添加 Agent 操作', 'Add an agent action'],
  'settings.plugins.grant.agentTool': ['允许 Agent 调用工具', 'Allow the agent to use a tool'],
  'settings.plugins.grant.search': ['允许 Agent 联网搜索', 'Allow the agent to search the web'],
  'settings.plugins.grant.domain': ['允许访问域名', 'Allow requests to a domain'],
  'settings.plugins.grant.httpTool': ['通过工具发起网络请求', 'Send network requests through a tool'],
  'settings.plugins.grant.httpRequest': ['更改工具发出的网络请求', 'Change the request made by a tool'],
  'settings.plugins.grant.credential': ['请求时使用托管凭据', 'Use a managed credential for requests'],
  'settings.plugins.grant.consume': ['调用 MCP 工具', 'Call MCP tools'],
  'settings.plugins.grant.expose': ['发布 MCP 工具', 'Publish MCP tools'],
  'settings.plugins.grant.commands': ['启用时可执行外部命令', 'Run external commands during setup'],
  'settings.plugins.grant.server': ['注册外部 MCP 服务', 'Register an external MCP server'],
  'settings.plugins.grant.serverTool': ['允许使用外部服务工具', 'Allow tools from the external server'],
  'settings.plugins.grant.allTools': ['允许使用外部服务的全部工具', 'Allow all tools from the external server'],
  'settings.plugins.upgrade.accept': ['我同意授予以上新增权限', 'I agree to grant the additional permissions listed above'],
  'settings.plugins.upgrade.older': [
    '我了解旧版本可能无法读取新版本的数据，仍要降级',
    'I understand that the older version may not read newer data and want to downgrade'
  ],
  'settings.plugins.upgrade.keepDisabled': ['更新后插件将继续保持停用。', 'The plugin will remain disabled after this update.'],
  'settings.plugins.upgrade.keepData': ['替换插件包会保留现有私有数据。请确保新包来源可信。', 'Replacing the package preserves private data. Only proceed with a trusted package.'],
  'settings.plugins.upgrade.rolledBack': ['更新失败，已恢复旧版本。', 'Update failed. The previous version was restored.'],
  'settings.plugins.upgrade.stale': ['预览已失效，请重新检查新包。', 'This preview is stale. Review the package again.'],
  'settings.plugins.upgrade.recovery': [
    '更新失败且自动恢复未完成。请保留插件目录和备份，检查错误详情后再操作。',
    'The update failed and automatic recovery is incomplete. Keep the plugin directory and backup and review the error before continuing.'
  ],

  'settings.plugins.action.activate': ['启用', 'Activate'],
  'settings.plugins.action.deactivate': ['停用', 'Deactivate'],
  'settings.plugins.action.reload': ['重载', 'Reload'],
  'settings.plugins.action.uninstall': ['卸载', 'Uninstall'],
  'settings.plugins.action.busy': ['处理中…', 'Working…'],
  'settings.plugins.action.failed': ['操作失败', 'Action failed'],
  'settings.plugins.action.uninstallConfirm': [
    '将删除 {id} 的安装目录。默认保留插件私有数据，重新安装后同一 ID 的插件可再次使用。',
    'The installed folder for {id} will be removed. Private data is kept by default and can be used again by a plugin with the same ID.'
  ],
  'settings.plugins.action.deleteData': ['同时删除插件私有数据（不可恢复）', 'Also permanently delete private plugin data'],
  'settings.plugins.action.deleteScope': [
    '删除范围包括该插件由 arkd 管理的配置和数据文件（如记忆文件），以及它在当前客户端的全部页面偏好。其他浏览器的偏好、导出文件和第三方程序会保留。',
    'This removes plugin settings and data files managed by arkd, plus this plugin’s page preferences in the current client. Other browsers, exports and third-party programs are unaffected.'
  ],
  'settings.plugins.action.uninstallDone': ['已卸载 {id}，私有数据已保留。', 'Uninstalled {id}. Private data was kept.'],
  'settings.plugins.action.uninstallCleared': ['已卸载 {id} 并清除私有数据。', 'Uninstalled {id} and cleared its private data.'],
  'settings.plugins.action.clearFailed': [
    '已卸载 {id}，但当前客户端的部分页面偏好未能清除。',
    'Uninstalled {id}, but some page preferences could not be cleared in this client.'
  ],

  'settings.plugins.disabled.title': ['已停用的插件', 'Disabled plugins'],
  'settings.plugins.disabled.desc': [
    '这些插件已安装在磁盘上，但被 .disabled 标记挂起，当前不贡献任何页面、面板或工具。',
    'These plugins are installed but suspended by a .disabled marker; they contribute no pages, panels or tools.'
  ]
} as const
