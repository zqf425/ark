import { useEffect, useRef, useState } from 'react'
import { ApiError } from '../../../shared/api/client'
import { describeError } from '../../../shared/api/error-describe'
import type { CodeRunDetail, CodeRunRequest, CodeRunSummary } from '../../../shared/contracts'
import { useI18n } from '../../../shared/i18n'
import { Button, Icon } from '../../../shared/ui'
import { useDialogFocus } from '../../../shared/ui/focus'
import { codeRun } from '../api/apps-api'
import type { CodePrompt } from '../bridge'
import { NewCodeRun } from './NewCodeRun'
import { RunDetails, type RunAction } from './RunDetails'
import './code-session.css'

type Props = {
  instance: string
  plugin: string
  page: string
  request: CodePrompt
  signal: AbortSignal
  dismiss: (summary: CodeRunSummary | null) => void
  onInactive: () => void
  openThread: (threadId: string) => void
}

/** One foreground snapshot at a time. A manual action retires a slow poll before submitting. */
function useRun(props: Props) {
  const { page, instance, request, signal, onInactive, dismiss } = props
  const { t } = useI18n()
  const [detail, setDetail] = useState<CodeRunDetail>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const active = useRef<AbortController>()

  async function send(body: CodeRunRequest) {
    if (signal.aborted || busy) return
    active.current?.abort()
    const controller = new AbortController()
    active.current = controller
    if (body.action !== 'detail') setBusy(true)
    setError('')
    try {
      const result = await codeRun(page, body, controller.signal)
      if (controller.signal.aborted || signal.aborted) return
      const next = result.detail
      if (!next || (body.id && next.summary.id !== body.id)) throw new Error(t('codeRun.requestFailed'))
      if (body.action === 'create') dismiss(next.summary)
      else setDetail(next)
    } catch (reason) {
      if (controller.signal.aborted || signal.aborted) return
      if (reason instanceof ApiError && ([401, 403, 410].includes(reason.status) || reason.detail === 'app_inactive')) {
        onInactive()
        return
      }
      setError(describeError(reason, t))
    } finally {
      if (!controller.signal.aborted) setBusy(false)
    }
  }

  function read() {
    if (request.kind === 'open') void send({ action: 'detail', instance, id: request.id })
  }

  useEffect(() => {
    let disposed = false
    const abort = () => {
      disposed = true
      active.current?.abort()
    }
    signal.addEventListener('abort', abort, { once: true })
    // Ignore the StrictMode probe before opening the first detail request.
    queueMicrotask(() => { if (!disposed) read() })
    return () => {
      signal.removeEventListener('abort', abort)
      abort()
    }
  }, [request, signal])

  useEffect(() => {
    if (!detail || detail.summary.status !== 'running' || busy || error) return
    const timer = window.setTimeout(read, 2500)
    return () => window.clearTimeout(timer)
  }, [detail, busy, error])

  async function start(workspace: string, test_command: string) {
    if (request.kind !== 'create') return
    await send({ action: 'create', instance, workspace, test_command, ticket: request.ticket, intake: request.intake })
  }

  function perform(action: RunAction, feedback?: string) {
    if (!detail || error) return
    const { id, revision } = detail.summary
    void send({ action, instance, id, ...(action === 'pause' ? {} : { revision }), ...(feedback ? { feedback } : {}) })
  }
  return { detail, busy, error, perform, start, read }
}

/** This surface belongs to the trusted Web host. The sandbox only receives a projected summary on close. */
export function CodeSessionDialog(props: Props): JSX.Element {
  const { t } = useI18n()
  const { request, plugin, dismiss, openThread } = props
  const { detail, busy, error, perform, start, read } = useRun(props)
  const close = () => { if (!busy) dismiss(detail?.summary ?? null) }
  const focus = useDialogFocus(true, close)
  const title = t(request.kind === 'create' ? 'codeRun.create' : 'codeRun.detail')
  const ticket = request.kind === 'create' ? request.ticket : detail?.summary.ticket
  return (
    <div className="ark-confirmdialog code-run">
      <div className="ark-confirmdialog__scrim" />
      <div className="code-run__dialog" role="dialog" aria-modal="true" aria-label={title}
        tabIndex={-1} ref={focus.ref} onKeyDown={focus.onKeyDown}>
        <header className="code-run__head">
          <div>
            <div className="code-run__identity"><Icon name="shield" size={14} />{t('codeRun.host')} <code>{plugin}</code></div>
            <strong>{title} <bdi>{ticket}</bdi></strong>
          </div>
          <Button size="sm" variant="ghost" data-autofocus disabled={busy} onClick={close}>{t('common.close')}</Button>
        </header>
        {error && <div className="code-run__notice" role="alert">
          <span>{error}</span>
          {request.kind === 'open' && <Button size="sm" onClick={read}>{t('common.refresh')}</Button>}
        </div>}
        {request.kind === 'create' ? (
          <NewCodeRun intake={request.intake} busy={busy} start={start} cancel={close} />
        ) : detail ? (
          <RunDetails key={detail.summary.status === 'running' ? 'active' : detail.summary.revision}
            detail={detail} locked={busy || !!error} perform={perform}
            openThread={() => { close(); openThread(detail.thread_id) }} />
        ) : !error && <div className="code-run__body" role="status">{t('common.working')}</div>}
      </div>
    </div>
  )
}
