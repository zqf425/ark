import { useEffect, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import { CopyButton } from '../../../shared/ui/copy'
import type { TurnApi } from '../hooks/use-turn'
import type { QueuedMessage } from '../state/runtime-slice'
import { useCodeSessionStore } from '../state/store'
import { threadReady } from './composer-availability'

/** Stable missing-queue view so unrelated store updates do not wake the composer. */
const EMPTY_QUEUE: QueuedMessage[] = []
const QUEUE_RETRY_MS = 500
const QUEUE_RETRY_MAX_MS = 15_000
const QUEUE_RETRY_LIMIT = 8

type QueueProps = {
  threadId: string | null
  ready: boolean
  submitting: React.RefObject<boolean>
  send: TurnApi['send']
}

function useQueueDrain({ threadId, ready, submitting, send }: QueueProps) {
  const queued = useCodeSessionStore((s) => (threadId ? (s.queuedMessages[threadId] ?? EMPTY_QUEUE) : EMPTY_QUEUE))
  const [tick, setTick] = useState(0)
  const head = queued[0]
  useEffect(() => {
    if (!threadId || !ready || submitting.current || !head) return
    const previous = head.delivery
    if (previous && previous.state !== 'waiting') return
    if (previous && previous.retryAt > Date.now()) {
      const timer = window.setTimeout(() => setTick((current) => current + 1), previous.retryAt - Date.now())
      return () => window.clearTimeout(timer)
    }

    // The previous thread's stream may still have been open at render time.
    const state = useCodeSessionStore.getState()
    if (!threadReady(state, threadId) || state.activeTurnId || state.sendingByThread[threadId]) return
    const claim = state.updateQueueHead(threadId, head, { state: 'sending' })
    if (!claim) return
    void send(head.text, [], head.id).then((result) => {
      if (result === 'accepted') {
        state.dequeueMessage(threadId, head.id)
        return
      }
      const attempt = (previous?.attempt ?? 0) + 1
      if ((result === 'retry' || result === 'conflict') && attempt <= QUEUE_RETRY_LIMIT) {
        const delay = Math.min(QUEUE_RETRY_MS * 2 ** (attempt - 1), QUEUE_RETRY_MAX_MS)
        state.updateQueueHead(threadId, claim, { state: 'waiting', attempt, retryAt: Date.now() + delay })
      } else {
        state.updateQueueHead(threadId, claim, { state: result === 'uncertain' ? 'uncertain' : 'paused' })
      }
    })
  }, [threadId, ready, submitting, head, tick, send])
  return queued
}

/** Only text is queued. Uploads remain in the editor for the next send or steer. */
export function ComposerQueue(props: QueueProps): JSX.Element | null {
  const { t } = useI18n()
  const { threadId } = props
  const queued = useQueueDrain(props)
  const removeQueuedMessage = useCodeSessionStore((s) => s.removeQueuedMessage)
  const updateQueueHead = useCodeSessionStore((s) => s.updateQueueHead)
  if (!queued.length) return null
  return (
    <div className="ark-composer__queue" role="list" aria-label={t('canvas.composer.queuedAria')}>
      {queued.map((message, index) => (
        <span key={message.id} className="ark-chip" role="listitem">
          <span className="ark-composer__queued-text">
            {t('canvas.composer.queuedChip', { index: index + 1 })} {message.text.slice(0, 40)}
            {message.text.length > 40 ? '…' : ''}
          </span>
          {threadId && (message.delivery?.state === 'paused' || message.delivery?.state === 'uncertain') ? (
            <button
              type="button"
              className="ark-linkbtn ark-composer__retry"
              disabled={!props.ready}
              onClick={() => updateQueueHead(threadId, message)}
            >
              {t(message.delivery.state === 'uncertain' ? 'canvas.composer.queuedUncertain' : 'canvas.composer.queuedRetry')}
            </button>
          ) : null}
          <CopyButton
            text={message.text}
            label={t('canvas.copy.queued')}
            copiedLabel={t('canvas.copy.copied')}
            className="ark-chip__copy"
          />
          <button
            type="button"
            className="ark-composer__dismiss"
            aria-label={t('canvas.composer.queuedRemove', { index: index + 1 })}
            onClick={() => {
              if (threadId) removeQueuedMessage(threadId, message.id)
            }}
          >
            ×
          </button>
        </span>
      ))}
    </div>
  )
}
