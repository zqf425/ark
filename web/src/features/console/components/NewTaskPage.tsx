import { useRef, useState } from 'react'
import { ApiError } from '../../../shared/api/client'
import { describeError } from '../../../shared/api/error-describe'
import { translateNow } from '../../../shared/i18n/current'
import { useI18n } from '../../../shared/i18n'
import { BrandMark, Button, Icon, useToast } from '../../../shared/ui'
import type { ThreadRuntimeSettings } from '../../../shared/contracts'
import { startFirstTurn } from '../../code-session/first-turn'
import { NEW_TASK_DRAFT_KEY } from '../../code-session/state/runtime-slice'
import { useCodeSessionStore } from '../../code-session/state/store'
import { Composer, type ComposerSubmit } from '../../code-session/components/Composer'
import { useViewStore } from '../../workbench/state/view-slice'
import type { ConsoleMeta } from '../hooks/use-console-meta'

/** Props stay `meta`-compatible with the other console scenes (unused here). */
export function NewTaskPage(_props: { meta?: ConsoleMeta }): JSX.Element {
  const { t } = useI18n()
  const push = useToast().push
  const setView = useViewStore((s) => s.setView)
  const setActiveThread = useCodeSessionStore((s) => s.setActiveThread)
  const pending = useCodeSessionStore((s) => s.pendingFirstTurn)
  const setPending = useCodeSessionStore((s) => s.setPendingFirstTurn)
  const busy = useCodeSessionStore((s) => !!s.sendingByThread[NEW_TASK_DRAFT_KEY])
  const [confirmed, setConfirmed] = useState(false)
  // React state updates are batched; Enter twice before a rerender must still
  // create only one thread.
  const inFlightRef = useRef(false)
  // Overrides picked on the page before the thread exists. Committed at start
  // time: the workspace seeds the create call, the rest merge into the fresh
  // thread's runtime. Cleared on success so the next task starts neutral.
  const [staged, setStaged] = useState<ThreadRuntimeSettings>(pending?.runtime ?? {})

  const stage = (patch: ThreadRuntimeSettings): void => {
    setStaged((current) => ({ ...current, ...patch }))
  }

  const open = (threadId: string, goal: boolean): void => {
    setActiveThread(threadId)
    if (goal) useCodeSessionStore.getState().openPanel('plan')
    setView('code')
  }

  const start: ComposerSubmit = async (text, attachmentIds, goal) => {
    if (busy || inFlightRef.current) return false
    inFlightRef.current = true
    setConfirmed(false)
    try {
      const id = await startFirstTurn({
        title: t('thread.list.defaultTitle'), runtime: staged, text, attachmentIds, goal
      }, confirmed)
      if (!id) return false
      setStaged({})
      open(id, !!goal)
      return true
    } catch (error) {
      const title = !useCodeSessionStore.getState().pendingFirstTurn ? 'console.new.failed'
        : !(error instanceof ApiError) ? 'console.new.lost'
        : error.status === 409 ? 'console.new.conflict' : 'console.new.serverError'
      push('error', t(title), describeError(error, translateNow))
      return false
    } finally {
      inFlightRef.current = false
    }
  }

  return (
    <section className="console-new" aria-label={t('console.new.title')}>
      <div className="console-new__wrap">
        <div className="console-new__kicker">
          <BrandMark size={18} />
          {t('console.new.kicker')}
        </div>
        <h2>{t('console.new.title')}</h2>
        <p className="console-new__sub">{t('console.new.subtitle')}</p>

        <Composer
          threadId={null}
          onPendingStart={start}
          stagedRuntime={staged}
          onStagedChange={stage}
        />

        {pending ? (
          <div className="console-new__pending" role="alert">
            <span>{t(`console.new.check.${pending.status}`)}</span>
            {pending.status === 'empty' && pending.request ? (
              <label>
                <input type="checkbox" checked={confirmed} disabled={busy}
                  onChange={(event) => setConfirmed(event.target.checked)} />
                {t('console.new.confirmRetry')}
              </label>
            ) : null}
            <div>
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => open(pending.threadId, !pending.request)}>
                {t('console.new.inspect')}
              </Button>
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => {
                setConfirmed(false)
                setPending(null)
              }}>
                {t('console.new.detach')}
              </Button>
            </div>
          </div>
        ) : (
          <div className="console-new__recent">
            <Icon name="clock" size={12} />
            {t('console.new.recentHint')}
          </div>
        )}
      </div>
    </section>
  )
}
