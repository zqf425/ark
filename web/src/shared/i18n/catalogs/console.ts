/**
 * ARK Console shell (approved proposal A): top bar, activity rail, status bar,
 * command palette, new-task page and the full-screen changes review.
 *
 * Panel/tab ids stay English literals; only visible strings are translated.
 * Every key has a zh-CN and en-US column; the en-US column must not contain
 * CJK, and identical values are only legitimate for ASCII identifiers.
 */
export const CONSOLE_MESSAGES = {
  'console.runtime.versionConflict': ['ark 与正在运行的服务版本不一致', 'ark and the running service have different versions'],
  'console.runtime.versionHint': [
    '当前应用需要 arkd {expected}，端口 18791 上运行的是 {actual}。请等现有任务结束后关闭该服务，再重新打开 ark。',
    'This app needs arkd {expected}. Port 18791 is running {actual}. Existing tasks can continue. Once they finish, stop that service and reopen ark.'
  ],
  'console.runtime.portConflict': ['无法连接本地服务', 'Cannot connect to the local service'],
  'console.runtime.portHint': [
    '无法确认端口 18791 上的服务是 arkd。请检查端口占用情况后重新打开 ark。',
    'The service on port 18791 could not be verified as arkd. Check which app is using that port, then reopen ark.'
  ],

  /* global top bar */
  'console.top.workspace': ['工作区', 'Workspace'],
  'console.top.branch': ['分支', 'Branch'],
  'console.top.search': ['搜索会话、文件、运行命令…', 'Search threads, files, commands…'],
  'console.top.running': ['运行中', 'Running'],
  'console.top.idle': ['就绪', 'Ready'],
  'console.top.theme': ['切换主题', 'Toggle theme'],
  'console.top.notifications': ['通知', 'Notifications'],
  'console.top.openCommand': ['打开命令面板', 'Open command palette'],
  'console.top.settings': ['设置', 'Settings'],
  'console.top.backToWorkbench': ['返回工作台', 'Back to workbench'],
  'console.top.refresh': ['重新检查运行时', 'Recheck runtime'],
  'console.top.help': ['帮助', 'Help'],

  /* help menu */
  'console.help.version': ['版本号', 'Version'],
  'console.help.openLogs': ['打开日志目录', 'Open logs folder'],
  'console.help.openLogsSuccess': ['已打开日志目录', 'Opened logs folder'],
  'console.help.openLogsFailed': ['打开日志目录失败', 'Could not open logs folder'],

  /* activity rail */

  /* status bar */
  'console.status.connected': ['arkd 已连接', 'arkd connected'],
  'console.status.offline': ['arkd 未连接', 'arkd offline'],
  'console.status.checking': ['检查中', 'Checking'],
  'console.status.changes': ['{count} 个变更', '{count} changes'],
  'console.status.changesClean': ['工作区干净', 'No local changes'],
  'console.status.commandHint': ['命令面板', 'Command palette'],

  /* inspector */
  'console.inspector.title': ['检查器', 'Inspector'],
  'console.inspector.collapse': ['折叠检查器', 'Collapse inspector'],
  'console.inspector.expand': ['展开检查器', 'Expand inspector'],

  /* command palette */
  'console.palette.title': ['命令面板', 'Command palette'],
  'console.palette.placeholder': ['输入命令、会话或文件…', 'Type a command, thread or file…'],
  'console.palette.groupActions': ['操作', 'Actions'],
  'console.palette.groupThreads': ['会话', 'Threads'],
  'console.palette.actionNew': ['新建任务', 'New task'],
  'console.palette.actionReview': ['审查工作区变更', 'Review workspace changes'],
  'console.palette.actionWorkbench': ['返回工作台', 'Back to workbench'],
  'console.palette.actionInspector': ['切换检查器', 'Toggle inspector'],
  'console.palette.actionSettings': ['打开设置', 'Open settings'],
  'console.palette.empty': ['没有匹配结果', 'No matching results'],
  'console.palette.hintNavigate': ['选择', 'Navigate'],
  'console.palette.hintOpen': ['打开', 'Open'],
  'console.palette.hintClose': ['关闭', 'Close'],

  /* new task page */
  'console.new.kicker': ['Code 运行时就绪', 'Code runtime ready'],
  'console.new.title': ['从这里开始一个新任务', 'Start a new task'],
  'console.new.subtitle': [
    '描述目标，ark 会自己读代码、改文件、跑测试。你可以随时接管。',
    'Describe the goal; ark reads code, edits files and runs tests. You can take over anytime.'
  ],
  'console.new.failed': ['创建任务失败', 'Could not create the task'],
  'console.new.lost': ['连接中断，无法确认送达', 'Connection lost. Delivery is uncertain.'],
  'console.new.conflict': ['启动请求发生冲突', 'The start request conflicted with another operation.'],
  'console.new.serverError': ['服务器返回启动错误', 'The server reported a start error.'],
  'console.new.check.unknown': ['暂时无法核对原会话。再次发送只会重新查询。', 'Could not verify the session. Send again to check it without resending.'],
  'console.new.check.active': ['原会话仍在运行，已暂停重试。', 'The session is running. Retry is paused.'],
  'console.new.check.recorded': ['原会话已有记录，请打开核对。', 'The session has activity. Open it to check what ran.'],
  'console.new.check.empty': ['暂未查到执行记录，已保留原会话和草稿。', 'No activity found yet. Your session and draft are preserved.'],
  'console.new.confirmRetry': [
    '我已核对，允许再次发送时在原会话重试相同内容、附件和设置。服务重启或回执过期可能导致重复执行。',
    'I checked the session. Allow Send to retry the same text, files and settings there. A server restart or expired receipt may cause duplicate execution.'
  ],
  'console.new.inspect': ['查看原会话', 'Open session'],
  'console.new.detach': ['保留原会话，下次发送新建任务', 'Keep session and start fresh on next send'],
  'console.new.recentHint': ['发送后进入会话画布，可随时接管。', 'Sending opens the session canvas; you can take over anytime.'],

  /* changes review */
  'console.review.title': ['变更审查', 'Review changes'],
  'console.review.files': ['变更集', 'Changed files'],
  'console.review.filter': ['过滤文件…', 'Filter files…'],
  'console.review.split': ['并排', 'Side by side'],
  'console.review.unified': ['统一', 'Unified'],
  'console.review.original': ['原始 · HEAD', 'Original · HEAD'],
  'console.review.modified': ['修改后 · 工作区', 'Modified · workspace'],
  'console.review.notes': ['审查意见', 'Review notes'],
  'console.review.notesEmpty': ['暂无审查意见。', 'No review notes yet.'],
  'console.review.notesHint': ['在工作台发起评审回合后，子代理建议会显示在这里。', 'Start a review turn in the workbench to collect subagent findings here.'],
  'console.review.noSelection': ['选择一个文件查看差异', 'Select a file to view its diff'],
  'console.review.noChanges': ['当前工作区没有未提交变更。', 'There are no uncommitted changes.'],
  'console.review.loading': ['正在读取工作区差异…', 'Loading workspace diff…'],
  'console.review.acceptAll': ['全部接受', 'Accept all'],
  'console.review.rewind': ['回退本回合', 'Rewind turn'],
  'console.review.commit': ['提交变更', 'Commit changes'],
  'console.review.addComment': ['添加行内评论', 'Add inline comment'],
  'console.review.staged': ['已暂存', 'Staged'],
  'console.review.unstaged': ['未暂存', 'Unstaged'],
  'console.review.untracked': ['未跟踪', 'Untracked'],
  'console.review.noPatch': ['该文件没有可用的行级补丁。', 'No line-level patch for this file.'],
  'console.review.binary': ['二进制文件', 'Binary file'],
  'console.review.truncated': ['差异已截断', 'Diff truncated'],
  'console.review.openWorkbench': ['返回工作台', 'Back to workbench']
} as const
