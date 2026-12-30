import { useState } from 'react'
import type { CodeRunDetail } from '../../../shared/contracts'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { Button, Icon } from '../../../shared/ui'
import { CheckField, Field } from '../../../shared/ui/Field'

const stages = new Map<string, MessageKey>([
  ['spec', 'codeRun.stage.spec'], ['context', 'codeRun.stage.context'], ['design', 'codeRun.stage.design'],
  ['implement', 'codeRun.stage.implement'], ['verify', 'codeRun.stage.verify'], ['review', 'codeRun.stage.review'],
  ['fix', 'codeRun.stage.fix'], ['done', 'codeRun.stage.done']
])
const statuses = new Map<string, MessageKey>([
  ['running', 'codeRun.status.running'], ['approval', 'codeRun.status.approval'], ['paused', 'codeRun.status.paused'],
  ['blocked', 'codeRun.status.blocked'], ['completed', 'codeRun.status.completed']
])

function Progress({ detail }: { detail: CodeRunDetail }) {
  const { t } = useI18n()
  const { summary } = detail
  const stage = stages.get(summary.stage)
  const status = statuses.get(summary.status)
  return (
    <div className="code-run__row" role="status">
      <strong>{stage ? t(stage) : summary.stage}</strong>
      <span className="code-run__status" data-status={summary.status}>{status ? t(status) : summary.status}</span>
      {summary.task_count > 0 && (
        <span>{t('codeRun.tasks', {
          index: Math.min(summary.task_index + 1, summary.task_count), count: summary.task_count
        })}</span>
      )}
      <span>{t('codeRun.fixes', { used: summary.fixes, limit: summary.max_fixes })}</span>
      <span>{t('codeRun.version', { revision: summary.revision })}</span>
    </div>
  )
}

function currentDocument(detail: CodeRunDetail, paths: string[]): string | undefined {
  const { stage, task_index, fixes } = detail.summary
  const candidates = [stage === 'done' ? 'review.md' : stage + '.md']
  if (stage === 'implement') {
    try {
      const tasks: unknown = JSON.parse(detail.documents['tasks.json'] ?? '[]')
      const task = Array.isArray(tasks) && tasks[task_index]
      if (typeof task?.id === 'string') candidates.unshift('tasks/' + task.id + '/report.md')
    } catch { /* Malformed documents remain available as plain text. */ }
  }
  if (stage === 'fix') candidates.unshift('fix-log-' + fixes + '.md')
  candidates.push('verify.md', 'design.md', 'context.md', 'spec.md', 'intake.md')
  return candidates.find((path) => paths.includes(path)) ?? paths.find((path) => !path.startsWith('history/'))
}

/** Treat project and model output as inert text, including Markdown and HTML fragments. */
function Documents({ detail }: { detail: CodeRunDetail }) {
  const { t } = useI18n()
  const [selection, setSelection] = useState('')
  const paths = Object.keys(detail.documents)
  const current = paths.includes(selection) ? selection : currentDocument(detail, paths)
  const primary = ['spec.md', 'design.md', 'tasks.json'].filter((name) => paths.includes(name))
  if (!current) return <p>{t('codeRun.noDocuments')}</p>
  return (
    <div className="code-run__docs">
      <div className="code-run__row" role="group" aria-label={t('codeRun.documents')}>
        {primary.map((path) => (
          <Button size="sm" key={path} variant={path === current ? 'default' : 'ghost'}
            aria-pressed={path === current} onClick={() => setSelection(path)}>
            <bdi>{path}</bdi>
          </Button>
        ))}
        <select className="ark-field__select" aria-label={t('codeRun.documents')} value={current}
          onChange={(event) => setSelection(event.target.value)}>
          {paths.map((path) => <option key={path} value={path}>{path}</option>)}
        </select>
      </div>
      <pre tabIndex={0} aria-label={current}>{detail.documents[current]}</pre>
    </div>
  )
}

export type RunAction = 'approve' | 'revise' | 'resume' | 'pause' | 'retry_test'

type Props = {
  detail: CodeRunDetail
  locked: boolean
  perform: (action: RunAction, feedback?: string) => void
  openThread: () => void
}

export function RunDetails({ detail, locked, perform, openThread }: Props): JSX.Element {
  const { t } = useI18n()
  const [feedback, setFeedback] = useState('')
  const [consent, setConsent] = useState(false)
  const [retryAccepted, setRetryAccepted] = useState(false)
  const { status, stage } = detail.summary
  const approval = status === 'approval' && !detail.rebind && (stage === 'spec' || stage === 'design')
  const exhausted = !detail.rebind && detail.error === 'repair limit reached'
  const stopped = status === 'paused' || status === 'blocked'
  const unknown = detail.error === 'test outcome unknown'
  const retry = stopped && unknown && !detail.rebind
  const resume = !exhausted && !retry && (stopped || (status === 'approval' && detail.rebind))
  const needsContext = !detail.rebind && detail.error === 'NEEDS_CONTEXT'
  const design = stage === 'design'
  const note = feedback.trim()
  const tooLong = [...note].length > 4000
  return (
    <>
      <div className="code-run__body">
        <Progress detail={detail} />
        <dl className="code-run__facts">
          <dt>{t('codeRun.project')}</dt><dd><bdi>{detail.workspace}</bdi></dd>
          <dt>{t('codeRun.command')}</dt><dd><code>{detail.test_command}</code></dd>
        </dl>
        {detail.error && <pre role="alert">{needsContext ? t('codeRun.missing')
          : exhausted ? t('codeRun.exhausted') : unknown ? t('codeRun.unknown') : detail.error}</pre>}
        {detail.rebind && <p className="code-run__warning">{t('codeRun.rebindHint')}</p>}
        <details>
          <summary>{t('codeRun.intake')}</summary>
          <pre className="code-run__intake">{detail.intake}</pre>
        </details>
        <Documents detail={detail} />
        {(detail.scope.length > 0 || (approval && design)) && (
          <div className="code-run__scope">
            <strong>{t('codeRun.scope')}</strong>
            {detail.scope.length ? <ul>{detail.scope.map((file) => (
              <li key={file}><code><bdi>{file}</bdi></code></li>
            ))}</ul> : <p>{t('common.none')}</p>}
          </div>
        )}
        {approval && <p className="code-run__warning">{t(design ? 'codeRun.scopeHint' : 'codeRun.review')}</p>}
        {resume && <p className="code-run__warning">{t('codeRun.resumeHint')}</p>}
        {resume && detail.rebind && <CheckField label={t('codeRun.trust')} checked={consent}
          disabled={locked} onChange={setConsent} />}
        {retry && <CheckField label={t('codeRun.retryConsent')} checked={retryAccepted}
          disabled={locked} onChange={setRetryAccepted} />}
        {(approval || resume) && (
          <Field htmlFor="code-feedback" label={t(approval ? 'codeRun.reason' : needsContext ? 'codeRun.context' : 'codeRun.note')}>
            <textarea id="code-feedback" rows={2} value={feedback}
              disabled={locked} onChange={(event) => setFeedback(event.target.value)} />
            {tooLong && <p role="alert">{t('codeRun.long')}</p>}
          </Field>
        )}
      </div>
      <div className="code-run__footer">
        <Button size="sm" disabled={locked || status === 'running'} variant="ghost" onClick={openThread}>
          <Icon name="chat" size={13} />{t(status === 'running' ? 'codeRun.pauseBeforeOpen' : 'codeRun.thread')}
        </Button>
        <span className="code-run__spacer" />
        {status === 'running' && <Button size="sm" disabled={locked} onClick={() => perform('pause')}>
          <Icon name="stop" size={13} />{t('codeRun.pause')}
        </Button>}
        {approval && (
          <>
            <Button size="sm" disabled={locked || !note || tooLong} onClick={() => perform('revise', note)}>
              {t('codeRun.revise')}
            </Button>
            <Button size="sm" variant="primary" disabled={locked || !!note} onClick={() => perform('approve')}>
              {t(design ? 'codeRun.approveDesign' : 'codeRun.approveSpec')}
            </Button>
          </>
        )}
        {retry && (
          <Button size="sm" variant="danger" disabled={locked || !retryAccepted} onClick={() => {
            setRetryAccepted(false)
            perform('retry_test')
          }}>{t('codeRun.retry')}</Button>
        )}
        {resume && (
          <Button size="sm" variant="primary" disabled={locked || tooLong || (needsContext && !note) || (detail.rebind && !consent)}
            onClick={() => perform('resume', note || undefined)}>
            {t(detail.rebind ? 'codeRun.rebind' : 'codeRun.resume')}
          </Button>
        )}
      </div>
    </>
  )
}
