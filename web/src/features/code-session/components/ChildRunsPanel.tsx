import { useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { translateNow } from '../../../shared/i18n/current'
import type { ChildRunSummary } from '../../../shared/contracts'
import { Button, useToast } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import { abortChildRun, resumeChildRun, steerChildRun } from '../api/child-runs-api'
import { childCompletionStatusKey } from '../child-completion-status'
import { useChildRunList } from '../hooks/use-child-activity'
import { childRunDuration, childRunMeta, formatChildRunDuration } from './child-run-meta'
import { ChildRunViewer } from './ChildRunViewer'
import { ChildRunStatusDot } from './ChildRunStatusDot'

function describe(error: unknown): string {
  return describeError(error, translateNow)
}

/** Settled runs collapse into one muted "finished" group after this many. */
const FINISHED_VISIBLE = 3

/**
 * Lifecycle state of one child run, resolved once per render: the status dot
 * class, the chip class and the busy/resumable flags all derive from it, so no
 * call site re-derives "is this one running?" from the raw status string.
 */
function statusOf(child: ChildRunSummary): {
  state: 'queued' | 'running' | 'completed' | 'failed' | 'aborted' | 'ended'
  active: boolean
  resumable: boolean
  settled: boolean
} {
  switch (child.status) {
    case 'queued':
      return { state: 'queued', active: true, resumable: false, settled: false }
    case 'running':
      return { state: 'running', active: true, resumable: false, settled: false }
    case 'completed':
      return { state: 'completed', active: false, resumable: false, settled: true }
    case 'failed':
      return { state: 'failed', active: false, resumable: true, settled: true }
    case 'aborted':
      return { state: 'aborted', active: false, resumable: true, settled: true }
    default:
      return { state: 'ended', active: false, resumable: false, settled: true }
  }
}

type RowProps = {
  threadId: string
  child: ChildRunSummary
  onChanged: () => void
}

function ChildRunRow(props: RowProps): JSX.Element {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(false)
  const { child } = props
  const status = statusOf(child)
  const active = status.active
  const meta = childRunMeta(child)
  const durationMs = childRunDuration(child)

  return (
    <div className={`ark-childrow${expanded ? ' is-open' : ''}`}>
      <button
        type="button"
        className="ark-childrow__head"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
      >
        <span className={`ark-childrow__chevron${expanded ? ' is-open' : ''}`} aria-hidden="true">
          {expanded ? '▾' : '▸'}
        </span>
        <ChildRunStatusDot state={status.state} />
        <span className="ark-childrow__label" title={child.label}>
          {child.label}
        </span>
        {durationMs !== null ? (
          <span className="ark-childrow__duration">{formatChildRunDuration(durationMs)}</span>
        ) : null}
        {meta.length > 0 ? (
          <span className="ark-childrow__meta">{meta.map((part) => t(part.key, part.params)).join(' · ')}</span>
        ) : null}
        {!active && !status.settled ? null : (
          <span className={`ark-chip ${active ? 'ark-chip--live' : status.state === 'failed' || status.state === 'aborted' ? 'ark-chip--error' : ''}`}>
            {t(childCompletionStatusKey(child.status))}
          </span>
        )}
      </button>
      <ChildRunDetails {...props} expanded={expanded} status={status} />
    </div>
  )
}

/** Keep the draft across collapse, but poll the viewer only while expanded. */
function ChildRunDetails({
  threadId, child, onChanged, expanded, status
}: RowProps & { expanded: boolean; status: ReturnType<typeof statusOf> }): JSX.Element | null {
  const { t } = useI18n()
  const toast = useToast()
  const [busy, setBusy] = useState<'send' | 'abort' | null>(null)
  const busyRef = useRef(false)
  const [steerDraft, setSteerDraft] = useState('')
  if (!expanded) return null

  const { active, resumable } = status
  const run = async (key: 'send' | 'abort', action: () => Promise<unknown>): Promise<void> => {
    if (busyRef.current) return
    busyRef.current = true
    setBusy(key)
    const sent = key === 'send' ? steerDraft : null
    try {
      await action()
      if (key === 'send' && sent !== null) {
        setSteerDraft((current) => (current === sent ? '' : current))
      }
      onChanged()
    } catch (error) {
      toast.push('error', t('canvas.childRuns.actionFailed'), describe(error))
    } finally {
      busyRef.current = false
      setBusy(null)
    }
  }

  const send = (): void => {
    const text = steerDraft.trim()
    if (!text || busyRef.current) return
    const submit = active ? steerChildRun : resumeChildRun
    void run('send', () => submit(threadId, child.id, text))
  }

  return (
    <div className="ark-childrow__viewer">
      <div className="ark-childrow__viewerHead">
        <span className="ark-childrow__viewerTitle">{t('canvas.childRuns.viewerTitle')}</span>
        {active ? <span className="ark-dot ark-dot--live" aria-hidden="true" /> : null}
      </div>
      <ChildRunViewer threadId={threadId} childId={child.id} active={active} />
      {active || resumable ? (
        <div className="ark-childrow__steer">
          <textarea
            className="ark-childrow__steerInput"
            rows={2}
            value={steerDraft}
            placeholder={t(active ? 'canvas.childRuns.steerPlaceholder' : 'canvas.childRuns.resumePlaceholder')}
            aria-label={t(active ? 'canvas.childRuns.steerAria' : 'canvas.childRuns.resumeAria')}
            onChange={(event) => setSteerDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing) return
              event.preventDefault()
              send()
            }}
          />
          <div className="ark-childruns__actions">
            <Button size="sm" disabled={!steerDraft.trim() || busy !== null} onClick={send}>
              {t(active ? 'canvas.childRuns.steerSend' : 'canvas.childRuns.resumeSend')}
            </Button>
            {active ? (
              <Button
                size="sm"
                variant="danger"
                disabled={busy !== null}
                onClick={() => void run('abort', () => abortChildRun(threadId, child.id))}
              >
                {busy === 'abort' ? t('canvas.childRuns.aborting') : t('canvas.childRuns.abort')}
              </Button>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  )
}

export function ChildRunsPanel({ threadId }: { threadId: string }): JSX.Element | null {
  const { t } = useI18n()
  const toast = useToast()
  const { data, refresh: reload } = useChildRunList(threadId)
  const [rowsFor, setRowsFor] = useState(threadId)
  const [showAllFinished, setShowAllFinished] = useState(false)
  if (rowsFor !== threadId) {
    setRowsFor(threadId)
    setShowAllFinished(false)
  }

  const refresh = (): void => {
    reload((error) => toast.push('error', t('canvas.childRuns.loadFailed'), describe(error)))
  }

  if (!data || data.child_runs.length === 0) {
    return (
      <p className="ark-panel__hint">{t('canvas.childRuns.empty')}</p>
    )
  }

  // Claude-style ordering: everything with a pulse sits on top, settled runs
  // sink below and overflow into one expandable count so old runs stop
  // crowding the live ones.
  const rows = [...data.child_runs].sort((a, b) => {
    const aSettled = statusOf(a).settled ? 1 : 0
    const bSettled = statusOf(b).settled ? 1 : 0
    if (aSettled !== bSettled) return aSettled - bSettled
    const delta = Date.parse(b.created_at) - Date.parse(a.created_at)
    if (Number.isFinite(delta) && delta !== 0) return delta
    if (a.created_at !== b.created_at) return a.created_at < b.created_at ? 1 : -1
    return a.id < b.id ? 1 : a.id > b.id ? -1 : 0
  })
  const settledRows = rows.filter((child) => statusOf(child).settled)
  const hiddenFinished = showAllFinished ? 0 : Math.max(0, settledRows.length - FINISHED_VISIBLE)
  const visibleRows = showAllFinished ? rows : rows.slice(0, rows.length - hiddenFinished)

  return (
    <section className="ark-childruns">
      {/* The inspector tab already carries the "子代理" title, so the header
          only reports the live/settled split. */}
      <header>
        <span className="ark-childruns__count" data-active={data.active > 0 ? 'yes' : 'no'}>
          {data.active > 0 ? t('canvas.childRuns.active', { count: data.active }) : t('canvas.childRuns.idle', { count: data.child_runs.length })}
        </span>
      </header>
      <div className="ark-childruns__list">
        {visibleRows.map((child) => (
          <ChildRunRow key={child.id} threadId={threadId} child={child} onChanged={refresh} />
        ))}
        {hiddenFinished > 0 ? (
          <button
            type="button"
            className="ark-childruns__more"
            onClick={() => setShowAllFinished(true)}
          >
            {t('canvas.childRuns.showMore', { count: hiddenFinished })}
          </button>
        ) : null}
      </div>
    </section>
  )
}
