import { memo, useState } from 'react'
import type { ThreadItem } from '../../../shared/contracts'
import { formatClock } from '../../../shared/format'
import { useI18n } from '../../../shared/i18n'
import { CheckpointCard } from './CheckpointCard'

/**
 * Inline error row. `code` comes straight from the runtime error taxonomy
 * (design §6.2); the message is shown verbatim so operators can search logs.
 * The fallback is client copy and therefore localized.
 */
/* Memoized on their props like the other rows: the reducer keeps unchanged
 * items reference-stable, so these re-render only when their own payload does. */
export const ErrorRow = memo(function ErrorRow({ item }: { item: ThreadItem }): JSX.Element {
  const { t, locale } = useI18n()
  return (
    <div className="ark-errorrow" role="alert">
      <span className="ark-errorrow__mark">!</span>
      <div className="ark-errorrow__body">
        <p className="ark-errorrow__message">{item.text ?? item.detail ?? t('common.unknownError')}</p>
        <span className="ark-errorrow__meta">{formatClock(item.created_at, locale)}</span>
      </div>
    </div>
  )
})

/** Neutral notice row (compaction, abort reason, notices from the loop). */
export const NoticeRow = memo(function NoticeRow({ item }: { item: ThreadItem }): JSX.Element {
  const { t } = useI18n()
  // A compaction checkpoint is system handoff prose, not a human-facing note:
  // show it as a collapsed summary card instead of a wall of model-facing text
  // that reads like a failure after a restart.
  if (item.marker === 'context_checkpoint') return <CheckpointCard item={item} />
  const text = item.marker === 'undelivered_steering'
    ? t('canvas.notice.undeliveredSteering', { text: item.text ?? '' })
    : (item.text ?? item.detail ?? '')
  return (
    <div className="ark-notice">
      <span className="ark-notice__text">{text}</span>
    </div>
  )
})

/**
 * Tool result without a preceding call card: the runtime sends standalone
 * results when a tool is retried, so it gets its own collapsible row.
 */
export const ToolResultRow = memo(function ToolResultRow({ item }: { item: ThreadItem }): JSX.Element {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  const output = item.tool?.output ?? item.text ?? ''
  const ok = item.tool?.ok

  return (
    <div className="ark-toolresult">
      <button type="button" className="ark-toolresult__head" onClick={() => setOpen((v) => !v)}>
        <span className={`ark-chip ${ok === false ? 'ark-chip--error' : 'ark-chip--ok'}`}>
          {ok === false ? t('common.failed') : t('canvas.tool.completed')}
        </span>
        <span className="ark-toolresult__name">{item.tool?.tool ?? t('canvas.toolResult.name')}</span>
        <span className="ark-toolresult__meta">{open ? t('common.collapse') : t('common.expand')}</span>
      </button>
      {open ? <pre className="ark-tool__output">{output}</pre> : null}
    </div>
  )
})
