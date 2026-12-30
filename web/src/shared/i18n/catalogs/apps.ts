export const APP_MESSAGES = {
  'apps.title': ['应用', 'Apps'],
  'apps.manage': ['管理插件', 'Manage plugins'],
  'apps.permissions': ['应用权限', 'App permissions'],
  'apps.perm.agent': ['让 Agent 执行任务', 'Run agent tasks'],
  'apps.perm.code': [
    '请求 Code 会话。授权后可修改指定文件并执行真实测试命令',
    'Request Code sessions. Approval allows edits to specified files and runs a real test command'
  ],
  'apps.perm.sources': ['读取公开来源', 'Read public sources'],
  'apps.perm.storage': ['在本机保存偏好', 'Store local preferences'],
  'apps.perm.files': ['导出文本文件', 'Export text files'],
  'apps.perm.clipboard': ['写入剪贴板', 'Write to clipboard'],
  'apps.loading': ['正在打开应用…', 'Opening app…'],
  'apps.startTimeout': ['等待应用启动超时，请重新打开应用。', 'The app took too long to start. Reopen it to try again.'],
  'apps.isolation': ['无法确认应用与桌面权限已隔离，已阻止加载。请更新 ark 后重试。', 'The app was blocked because desktop access could not be isolated. Update ark and try again.'],
  'apps.script': ['应用脚本运行失败，请检查插件版本。', 'The app script failed. Check the plugin version.'],
  'apps.channel': ['应用通信中断，请重新打开应用。', 'The app connection was interrupted. Reopen the app to try again.'],
  'apps.failed': ['无法打开应用', 'Could not open app'],
  'apps.inactive': ['应用已停用或更新，请重新打开。', 'This app was disabled or updated. Reopen it to continue.'],
  'apps.noAccess': ['此操作未获授权。', 'Permission was denied.'],
  'apps.requestFailed': ['应用请求失败，请稍后重试。', 'App request failed. Try again later.'],
  'apps.invalid': ['请求格式不正确或内容超过限制。', 'Invalid request or content exceeds the limit.'],
  'apps.inputTooLong': [
    '任务输入过长，请缩短后重试。输入 JSON 最多为 4,096 个 UTF-16 代码单元和 8,192 个 UTF-8 字节。',
    'Shorten the task input and try again. The input JSON must fit within both 4,096 UTF-16 code units and 8,192 UTF-8 bytes.'
  ],
  'apps.allow': ['允许本次操作', 'Allow once'],
  'apps.stop': ['取消任务', 'Cancel task'],
  'apps.run': ['允许应用运行 Agent 任务？', 'Allow this app to run an agent task?'],
  'apps.runFallback': [
    '本次操作还允许读取一次备用公开来源 {url}',
    'This action also allows a single read of this public fallback source {url}'
  ],
  'apps.runDetail': [
    '{plugin} 请求执行 {action}。输入会发送至已配置的模型，可能产生费用。搜索使用已配置的 MCP，未配置时使用 DuckDuckGo 或 Bing。\n\n{input}',
    '{plugin} wants to run {action}. Your configured model receives the input and may incur charges. Search uses the configured MCP server, or DuckDuckGo or Bing if none is set.\n\n{input}'
  ],
  'apps.read': ['允许应用读取此公开网址？', 'Allow this app to read this public URL?'],
  'apps.readDetail': [
    '{plugin} 将收到此网址的内容。请勿批准含令牌或私人信息的链接。\n\n{url}',
    '{plugin} will receive the contents of this URL. Decline links containing tokens or private information.\n\n{url}'
  ],
  'apps.export': ['允许应用导出文件？', 'Allow this app to export a file?'],
  'apps.exportDetail': [
    '{plugin} 请求保存文件。使用前请检查文件内容。\n\n{filename} · {bytes} B',
    '{plugin} wants to save a file. Review its contents before use.\n\n{filename} · {bytes} B'
  ],
  'apps.copy': ['允许应用写入剪贴板？', 'Allow this app to write to the clipboard?'],
  'apps.copyDetail': [
    '{plugin} 将替换剪贴板现有内容（{bytes} 字节）。粘贴前请核对来源。',
    '{plugin} will replace the clipboard contents ({bytes} bytes). Verify the source before pasting.'
  ],
  'apps.cancelled': ['任务已取消。', 'Task cancelled.']
} as const
