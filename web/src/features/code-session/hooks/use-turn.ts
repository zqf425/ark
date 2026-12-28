/**
 * Turn commands: start a turn, interrupt the active one.
 *
 * The hook never invents item rows: the user's message and the assistant answer
 * both arrive as `ThreadItem`s over the event stream (design §7.10.3). It only
 * reflects command state (`sending` / `interrupting`) and errors.
 */
import { useCallback } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { ApiError } from '../../../shared/api/client'
import { translateNow } from '../../../shared/i18n/current'
import { interruptTurn, startTurn, steerTurn } from '../api/turns-api'
import { useCodeSessionStore } from '../state/store'

function describe(error: unknown): string {
  return describeError(error, translateNow)
}

export type TurnSendResult = 'accepted' | 'retry' | 'conflict' | 'permanent' | 'uncertain'

function failureResult(error: unknown): TurnSendResult {
  // A transport failure can happen after arkd accepted the turn. Resending
  // would duplicate user work without an explicit idempotency contract.
  if (!(error instanceof ApiError)) return 'permanent'
  if (error.status === 409) return 'conflict'
  return error.status >= 500 || error.status === 408 || error.status === 425 || error.status === 429
    ? 'retry'
    : 'permanent'
}

export type TurnApi = {
  send: (text: string, attachmentIds?: string[], requestId?: string, onStarted?: (turnId: string) => void) => Promise<TurnSendResult>
  steer: (text: string, attachmentIds?: string[]) => Promise<TurnSendResult>
  interrupt: () => Promise<void>
  canSend: boolean
  canInterrupt: boolean
  /** True while a turn is still registered, including the interrupt round-trip. */
  turnLive: boolean
}

export function useTurn(threadId: string | null): TurnApi {
  const sending = useCodeSessionStore((s) => Boolean(threadId && s.sendingByThread[threadId]))
  const interrupting = useCodeSessionStore((s) => s.interrupting)
  const setThreadSending = useCodeSessionStore((s) => s.setThreadSending)
  const setInterrupting = useCodeSessionStore((s) => s.setInterrupting)
  const setThreadCommandError = useCodeSessionStore((s) => s.setThreadCommandError)
  const streamStatus = useCodeSessionStore((s) => s.streamStatus)
  const activeTurnId = useCodeSessionStore((s) => s.activeTurnId)

  const send = useCallback(
    async (text: string, attachmentIds: string[] = [], requestId?: string, onStarted?: (turnId: string) => void): Promise<TurnSendResult> => {
      const trimmed = text.trim()
      if (!threadId || !trimmed) return 'permanent'
      const alreadySending = Boolean(useCodeSessionStore.getState().sendingByThread[threadId])
      if (!alreadySending && sending) return 'permanent'

      if (!alreadySending) setThreadSending(threadId, true)
      setThreadCommandError(threadId, null)
      try {
        const receipt = await startTurn(threadId, {
          text: trimmed, attachment_ids: attachmentIds, ...(requestId ? { request_id: requestId } : {})
        })
        if (receipt?.thread_id === threadId) onStarted?.(receipt.turn_id)
        return 'accepted'
      } catch (error) {
        setThreadCommandError(threadId, describe(error))
        if (requestId && !(error instanceof ApiError)) return 'uncertain'
        return failureResult(error)
      } finally {
        if (!alreadySending) setThreadSending(threadId, false)
      }
    },
    [sending, setThreadCommandError, setThreadSending, threadId]
  )

  const interrupt = useCallback(async (): Promise<void> => {
    if (!threadId || !activeTurnId || interrupting) return
    setInterrupting(true)
    setThreadCommandError(threadId, null)
    try {
      await interruptTurn(threadId, activeTurnId)
    } catch (error) {
      setThreadCommandError(threadId, describe(error))
    } finally {
      setInterrupting(false)
    }
  }, [activeTurnId, interrupting, setThreadCommandError, setInterrupting, threadId])

  const steer = useCallback(
    async (text: string, attachmentIds: string[] = []): Promise<TurnSendResult> => {
      const trimmed = text.trim()
      if (!threadId || !trimmed) return 'permanent'
      const state = useCodeSessionStore.getState()
      if (!activeTurnId || state.activeTurnId !== activeTurnId || state.activeThreadId !== threadId) {
        setThreadCommandError(threadId, translateNow('canvas.composer.steerEnded'))
        return 'permanent'
      }
      const alreadySending = Boolean(useCodeSessionStore.getState().sendingByThread[threadId])
      if (!alreadySending && sending) return 'permanent'
      if (!alreadySending) setThreadSending(threadId, true)
      setThreadCommandError(threadId, null)
      try {
        await steerTurn(threadId, activeTurnId, { text: trimmed, attachment_ids: attachmentIds })
        return 'accepted'
      } catch (error) {
        setThreadCommandError(threadId, describe(error))
        return failureResult(error)
      } finally {
        if (!alreadySending) setThreadSending(threadId, false)
      }
    },
    [activeTurnId, sending, setThreadCommandError, setThreadSending, threadId]
  )

  return {
    send,
    steer,
    interrupt,
    canSend: Boolean(threadId) && streamStatus === 'open' && !sending,
    canInterrupt: Boolean(threadId) && Boolean(activeTurnId) && !interrupting,
    turnLive: Boolean(threadId) && Boolean(activeTurnId)
  }
}
