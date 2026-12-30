export const CODE_RUN_MESSAGES = {
  'codeRun.create': ['创建 Code 会话', 'Create a Code session'],
  'codeRun.detail': ['Code 工单详情', 'Code run details'],
  'codeRun.host': ['ark 宿主', 'ark host'],
  'codeRun.project': ['项目工作区', 'Project workspace'],
  'codeRun.folder': ['选择目录', 'Choose folder'],
  'codeRun.projectHint': ['选择最近的项目或输入绝对路径', 'Select a recent project or enter an absolute path'],
  'codeRun.command': ['测试命令', 'Test command'],
  'codeRun.commandHint': ['输入单行命令，如 npm test', 'One command, for example npm test'],
  'codeRun.commandInvalid': ['请输入不超过 512 个字符的单行命令。', 'Use a single line with up to 512 characters.'],
  'codeRun.intake': ['工单需求', 'Request'],
  'codeRun.access': [
    '项目内容和需求可能发送至已配置的模型并产生费用。规格和设计分别需要你批准。批准设计后，Agent 可在指定范围内修改文件，宿主会在项目下运行你填写的测试命令。',
    'The configured model may receive project content and your request, which may incur charges. You approve the specification and design separately. After design approval, the agent may edit the listed files and the host runs your test command in the project.'
  ],
  'codeRun.trust': [
    '我信任此项目和插件，并了解测试命令会执行项目代码，可能影响指定文件以外的内容。',
    'I trust this project and plugin. The test command runs project code and may affect files outside the listed scope.'
  ],
  'codeRun.start': ['授权并启动', 'Authorize and start'],
  'codeRun.validateFailed': ['该目录不能用作工作区，请重新选择。', 'Choose a valid workspace folder.'],
  'codeRun.normalized': ['已显示工作区实际路径，请核对后重新确认。', 'Review the resolved workspace path and confirm again.'],
  'codeRun.pauseBeforeOpen': ['暂停后可打开 Code 会话', 'Pause before opening Code'],
  'codeRun.thread': ['打开 Code 会话', 'Open Code session'],
  'codeRun.scope': ['允许修改或创建的文件', 'Files allowed for editing or creation'],
  'codeRun.scopeHint': [
    '批准后，Agent 只能写入下列相对路径的文本文件。宿主将运行上述命令，命令本身不受此文件列表限制。',
    'After approval, the agent can write text files only at the listed relative paths. The host runs the command above, which is not restricted to those files.'
  ],
  'codeRun.review': ['核对规格后批准，或填写理由要求修改。', 'Approve the specification or explain what needs to change.'],
  'codeRun.noDocuments': ['暂时没有阶段文档', 'No stage documents yet'],
  'codeRun.documents': ['阶段文档', 'Stage documents'],
  'codeRun.reason': ['驳回理由', 'Reason for requesting changes'],
  'codeRun.missing': ['请根据当前文档补充缺少的信息后继续。', 'Review the document and supply the missing information to resume.'],
  'codeRun.context': ['补充信息（必填）', 'Missing information (required)'],
  'codeRun.exhausted': ['修复次数已用尽，请核对审查结论后创建新工单。', 'The fix budget is exhausted. Review the findings and start a new run.'],
  'codeRun.note': ['继续说明（可选）', 'Additional instructions (optional)'],
  'codeRun.long': ['说明最多 4,000 个字符。', 'Instructions are limited to 4,000 characters.'],
  'codeRun.approveSpec': ['批准规格', 'Approve specification'],
  'codeRun.approveDesign': ['批准设计', 'Approve design'],
  'codeRun.revise': ['驳回修改', 'Request changes'],
  'codeRun.resume': ['继续执行', 'Resume'],
  'codeRun.resumeHint': [
    '继续执行时仍使用上方的工作区和测试命令。请先核对当前结果，避免重复操作。',
    'Resuming uses the workspace and test command shown above. Check existing results to avoid repeating work.'
  ],
  'codeRun.rebind': ['重新授权并从规格开始', 'Reauthorize and restart from specification'],
  'codeRun.rebindHint': [
    '插件版本或绑定已变化。重新授权将使原规格和设计审批失效，从规格阶段重新开始。',
    'The plugin version or binding changed. Reauthorization invalidates both approvals and restarts the specification stage.'
  ],
  'codeRun.pause': ['暂停', 'Pause'],
  'codeRun.unknown': ['验证中断，结果未知。请先检查项目和已有日志。', 'Verification was interrupted. Check the project and logs before taking further action.'],
  'codeRun.retryConsent': [
    '我了解上面的命令可能已经执行，重新运行可能重复写入文件或触发其他副作用。',
    'I understand the command above may have already run. Retrying may repeat file writes or other side effects.'
  ],
  'codeRun.retry': ['重新运行验证命令', 'Rerun verification command'],
  'codeRun.tasks': ['任务 {index} / {count}', 'Task {index} / {count}'],
  'codeRun.fixes': ['修复 {used} / {limit}', 'Fixes {used} / {limit}'],
  'codeRun.version': ['修订 {revision}', 'Revision {revision}'],
  'codeRun.requestFailed': ['未能确认最新状态，请刷新后核对。', 'Could not confirm the latest state. Refresh and check the result.'],
  'codeRun.stage.spec': ['需求规格', 'Specification'],
  'codeRun.stage.context': ['项目上下文', 'Context'],
  'codeRun.stage.design': ['方案设计', 'Design'],
  'codeRun.stage.implement': ['开发实现', 'Implementation'],
  'codeRun.stage.verify': ['运行验证', 'Verification'],
  'codeRun.stage.review': ['代码审查', 'Code review'],
  'codeRun.stage.fix': ['问题修复', 'Fixes'],
  'codeRun.stage.done': ['交付', 'Delivery'],
  'codeRun.status.running': ['执行中', 'Running'],
  'codeRun.status.approval': ['等待审批', 'Awaiting approval'],
  'codeRun.status.paused': ['已暂停', 'Paused'],
  'codeRun.status.blocked': ['受阻', 'Blocked'],
  'codeRun.status.completed': ['已完成', 'Completed']
} as const
