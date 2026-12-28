/**
 * Settings -> Workspace (general) and the appearance/runtime subsections.
 *
 * Keys already referenced by `GeneralSection.tsx` are kept byte-identical: the
 * `general-section-i18n` and `general-status-messages` tests pin them.
 */
export const SETTINGS_GENERAL_MESSAGES = {
  'settings.general.title': ['通用', 'General'],
  'settings.general.desc': ['默认模型、工作空间与日志级别。', 'Default model, workspace, and log level.'],
  'settings.general.configLoadFailed': ['运行时配置读取失败', 'Failed to read the runtime configuration'],
  'settings.general.unknownError': ['未知错误', 'Unknown error'],
  'settings.general.saveFailed': ['保存失败', 'Save failed'],
  'settings.general.rejected': ['运行时拒绝了该配置', 'The runtime rejected this configuration'],
  'settings.general.changed': ['已变更：{keys}', 'Changed: {keys}'],
  'settings.general.changedSeparator': ['、', ', '],
  'settings.general.models.title': ['默认模型', 'Default models'],
  'settings.general.models.hint': ['对话和听写可分别选择供应商与模型。', 'Choose a provider and model separately for chat and dictation.'],
  'settings.general.speech.label': ['默认语音模型', 'Default speech model'],
  'settings.general.speech.readAloud': ['语音会话中朗读回复', 'Read replies aloud in voice chat'],
  'settings.general.speech.readAloudHint': [
    '使用本机中文语音。关闭时，回复完成后直接继续听。',
    'Uses a local Chinese voice. When off, listening resumes as soon as the reply is complete.'
  ],
  'settings.general.speech.system': ['系统听写（本机）', 'System dictation (on device)'],
  'settings.general.speech.hint': ['系统听写在本机识别。选择语音模型后，录音结束时会将音频发送至所选供应商。', 'System dictation runs on device. Choosing a speech model sends each finished recording to the selected provider.'],
  'settings.general.speech.empty': ['系统听写在本机识别。要使用其他服务，请在「供应商」中添加语音模型并启用该供应商。', 'System dictation runs on device. For other services, add a speech model under Providers and enable its provider.'],
  'settings.general.speech.unavailable': ['已选模型不可用，请重新选择', 'Selected model unavailable. Choose another.'],
  'settings.general.speech.saved': ['默认语音模型已切换为 {model}，下次听写生效。', 'Default speech model set to {model} for your next dictation.'],
  'settings.general.speech.switchFailed': ['设置默认语音模型失败', 'Failed to set the default speech model'],
  'settings.general.defaultModel.label': ['默认模型', 'Default model'],
  'settings.general.defaultModel.hint': [
    '选择后立即保存。未单独指定模型的会话使用此对话模型。',
    'Saved immediately. Chats without a model override use this model.'
  ],
  'settings.general.defaultModel.noProviders': ['（暂无对话模型）', '(no chat models)'],
  'settings.general.defaultModel.unset': ['（未设置）', '(not set)'],
  'settings.general.defaultModel.active': ['真正在用', 'In use'],
  'settings.general.defaultModel.activeHint': [
    'active 表示当前实际发起请求的供应商；default 只是配置目标，运行中的会话可能要等到下一轮才切换。',
    'active is the provider actually serving requests; default is only the configured target, and a running thread may not switch until its next turn.'
  ],
  'settings.general.defaultModel.loadFailed': ['加载供应商失败', 'Failed to load providers'],
  'settings.general.defaultModel.switched': [
    '默认模型已切换为 {providerId} / {model}',
    'Default model switched to {providerId} / {model}'
  ],
  'settings.general.defaultModel.switchFailed': ['设置默认模型失败', 'Failed to set the default model'],
  'settings.general.workspace.label': ['工作区', 'Workspace'],
  'settings.general.workspace.hint': [
    '新会话默认从这里开始；未设置时使用 ~/.arkd/workspace。点击「更改…」选择新目录后立即生效。',
    'New threads start here; when unset, ~/.arkd/workspace is used. Click "Change…" to pick a new folder; the change applies immediately.'
  ],
  'settings.general.workspace.unset': [
    '未设置（使用 ~/.arkd/workspace）',
    'Not set (using ~/.arkd/workspace)'
  ],
  'settings.general.workspace.change': ['更改…', 'Change…'],
  'settings.general.workspace.updated': ['默认工作空间已更新', 'Default workspace updated'],
  'settings.general.workspace.browsing': ['选择中…', 'Selecting…'],
  'settings.general.workspace.pickFailed': ['文件夹选择器打开失败', 'Failed to open the folder picker'],
  'settings.general.workspace.statusFailed': ['工作空间状态读取失败', 'Failed to read the workspace status'],
  'settings.general.workspace.gitRepository': ['git 仓库', 'git repository'],
  'settings.general.workspace.exists': ['存在', 'exists'],
  'settings.general.workspace.missing': ['不存在', 'missing'],
  'settings.general.workspace.yes': ['是', 'yes'],
  'settings.general.workspace.no': ['否', 'no'],
  'settings.general.workspace.dirty': ['有未提交改动', 'uncommitted changes'],
  'settings.general.workspace.clean': ['干净', 'clean'],
  'settings.general.workspace.changeCount': ['变更数', 'Changed files'],
  'settings.general.workspace.reading': ['读取工作空间状态…', 'Reading the workspace status…'],
  'settings.general.logLevel.label': ['日志级别', 'Log level'],
  'settings.general.logLevel.hint': ['保存后立即生效（runtime 内部热切换）。', 'Applied immediately after saving (hot-swapped inside the runtime).'],
  'settings.general.logLevel.saved': ['日志级别已设为 {level}', 'Log level set to {level}'],
  'settings.general.logLevel.trace': ['trace（最详细）', 'trace (most verbose)'],
  'settings.general.logLevel.debug': ['debug', 'debug'],
  'settings.general.logLevel.info': ['info', 'info'],
  'settings.general.logLevel.warn': ['warn', 'warn'],
  'settings.general.logLevel.error': ['error', 'error'],
  'settings.general.logLevel.off': ['off（关闭日志）', 'off (logging disabled)']
} as const
