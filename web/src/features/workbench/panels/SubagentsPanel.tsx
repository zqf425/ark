import { useActiveThreadId, ChildRunsPanel } from '../../code-session'
import { useI18n } from '../../../shared/i18n'

/**
 * The inspector's subagent tab: the same ChildRunsPanel the parent stream used,
 * hosted as a resident side column. Claude-style placement — the conversation
 * keeps flowing while delegated work and its live trace live one tab away.
 */
export function SubagentsPanel(): JSX.Element {
  const { t } = useI18n()
  const threadId = useActiveThreadId()

  if (!threadId) return <p className="ark-panel__hint">{t('workbench.subagents.noThread')}</p>
  return <ChildRunsPanel threadId={threadId} />
}
