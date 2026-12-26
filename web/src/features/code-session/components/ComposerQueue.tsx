import { useEffect, useRef, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import { CopyButton } from '../../../shared/ui/copy'
import type { TurnApi } from '../hooks/use-turn'
import type { QueuedMessage } from '../state/runtime-slice'
import { useCodeSessionStore } from '../state/store'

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
  const dequeueMessage = useCodeSessionStore((s) => s.dequeueMessage)
  // Only one queue head may be in flight. The id guard makes a late completion
  // harmless if the user removed that head or appended an identical message.
  const draining = useRef<{ threadId: string; id: QueuedMessage['id'] } | null>(null)
  const retryAt = useRef<{ threadId: string; id: QueuedMessage['id']; at: number; attempt: number } | null>(null)
  const pausedHead = useRef<{ threadId: string; id: QueuedMessage['id'] } | null>(null)
  const [queueRetryVersion, setQueueRetryVersion] = useState(0)
  const queuedHead = queued[0]
  useEffect(() => () => {
    draining.current = null
    retryAt.current = null
    pausedHead.current = null
  }, [threadId])

  useEffect(() => {
    if (!threadId || !ready || submitting.current || !queuedHead) return
    if (draining.current) return
    if (pausedHead.current?.threadId === threadId && pausedHead.current.id === queuedHead.id) return
    const retry = retryAt.current
    if (retry?.threadId === threadId && retry.id === queuedHead.id && retry.at > Date.now()) {
      const timer = window.setTimeout(
        () => setQueueRetryVersion((version) => version + 1),
        retry.at - Date.now()
      )
      return () => window.clearTimeout(timer)
    }

    const request = { threadId, id: queuedHead.id }
    draining.current = request
    void send(queuedHead.text, []).then((result) => {
      if (draining.current === request) {
        draining.current = null
        if (result === 'retry' || result === 'conflict') {
          const attempt = retryAt.current?.threadId === request.threadId && retryAt.current.id === request.id
            ? retryAt.current.attempt + 1
            : 1
          if (attempt > QUEUE_RETRY_LIMIT) {
            retryAt.current = null
            pausedHead.current = request
          } else {
            const delay = Math.min(QUEUE_RETRY_MS * 2 ** (attempt - 1), QUEUE_RETRY_MAX_MS)
            retryAt.current = { ...request, at: Date.now() + delay, attempt }
          }
        } else retryAt.current = null
        if (result === 'permanent') pausedHead.current = request
        setQueueRetryVersion((version) => version + 1)
      }
      // An accepted delivery is removed by identity even after a thread switch;
      // a replacement head (including duplicate text) cannot be consumed by it.
      if (result === 'accepted') dequeueMessage(threadId, queuedHead.id)
    })
  }, [dequeueMessage, queueRetryVersion, queuedHead, ready, send, submitting, threadId])
  return queued
}

/** Only text is queued. Uploads remain in the editor for the next send or steer. */
export function ComposerQueue(props: QueueProps): JSX.Element | null {
  const { t } = useI18n()
  const { threadId } = props
  const queued = useQueueDrain(props)
  const removeQueuedMessage = useCodeSessionStore((s) => s.removeQueuedMessage)
  if (!queued.length) return null
  return (
    <div className="ark-composer__queue" role="list" aria-label={t('canvas.composer.queuedAria')}>
      {queued.map((message, index) => (
        <span key={message.id} className="ark-chip" role="listitem">
          {t('canvas.composer.queuedChip', { index: index + 1 })} {message.text.slice(0, 40)}
          {message.text.length > 40 ? '…' : ''}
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
