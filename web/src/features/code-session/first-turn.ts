import type { GoalControlRequest, ThreadRuntimeSettings } from '../../shared/contracts'
import { controlGoal, getPlan } from '../plans'
import { associateAttachment } from './api/attachments-api'
import { createThread, getThread, updateThread } from './api/threads-api'
import { startTurn } from './api/turns-api'
import { rememberFirstTarget } from './state/draft-storage'
import { nextTurnRequestId, type PendingFirstTurn } from './state/runtime-slice'
import { useCodeSessionStore } from './state/store'

/** One front-end capture authorizes a single ordinary first turn, never a goal or retry. */
export type VoiceStart = {
  signal: AbortSignal
  onStarted: (threadId: string, turnId: string) => void
}

type FirstTurn = {
  title: string
  runtime: ThreadRuntimeSettings
  text: string
  attachmentIds: string[]
  goal?: GoalControlRequest
  voice?: VoiceStart
}

async function prepare(input: FirstTurn): Promise<PendingFirstTurn> {
  const { workspace, ...runtime } = input.runtime
  const thread = await createThread({ title: input.title, ...(workspace ? { workspace } : {}) })
  const threadId = thread.thread_id
  // DELETE has no "only if still empty" precondition. Even a failed setup
  // cannot safely roll back a thread already exposed to other clients.
  useCodeSessionStore.getState().upsertThread(thread)
  if (Object.keys(runtime).length) await updateThread(threadId, { runtime })
  for (const id of input.attachmentIds) await associateAttachment(threadId, id)
  const request = input.goal ? null : {
    text: input.text, attachment_ids: input.attachmentIds, request_id: nextTurnRequestId()
  }
  return { threadId, goal: !!input.goal, request, runtime: input.runtime, status: 'unknown' }
}

async function inspect(pending: PendingFirstTurn): Promise<PendingFirstTurn['status']> {
  try {
    const signal = AbortSignal.timeout(5000)
    const [detail, plan] = await Promise.all([
      getThread(pending.threadId, signal),
      pending.goal ? getPlan(pending.threadId, signal) : undefined
    ])
    if (detail.summary.thread_id !== pending.threadId) return 'unknown'
    useCodeSessionStore.getState().upsertThread(detail.summary)
    if (detail.runtime_snapshot.active_turn || detail.summary.running) return 'active'
    if (detail.items.length || detail.child_ids.length || plan?.goal || plan?.goal_run) return 'recorded'
    return 'empty'
  } catch {
    return 'unknown'
  }
}

function sameRequest(pending: PendingFirstTurn, input: FirstTurn): boolean {
  const request = pending.request
  return !input.goal && !!request && request.text === input.text &&
    request.attachment_ids.length === input.attachmentIds.length &&
    request.attachment_ids.every((id, index) => id === input.attachmentIds[index]) &&
    Object.keys({ ...pending.runtime, ...input.runtime }).every((name) => {
      const key = name as keyof ThreadRuntimeSettings
      return pending.runtime[key] === input.runtime[key]
    })
}

/** A second submit is a read-only check unless the user confirmed this exact ordinary start. */
export async function startFirstTurn(input: FirstTurn, confirmed: boolean): Promise<string | null> {
  const { pendingFirstTurn, setPendingFirstTurn } = useCodeSessionStore.getState()
  if (input.voice && (input.voice.signal.aborted || input.goal || pendingFirstTurn)) return null
  if (pendingFirstTurn) {
    const status = await inspect(pendingFirstTurn)
    if (status !== 'empty' || !confirmed || !sameRequest(pendingFirstTurn, input)) {
      setPendingFirstTurn({ ...pendingFirstTurn, status })
      return null
    }
  }
  const pending = pendingFirstTurn ?? await prepare(input)
  // A user can leave voice chat while create/PATCH is pending. After submission
  // the existing uncertain-delivery protocol still owns the result.
  if (input.voice?.signal.aborted) return null
  rememberFirstTarget(pending)
  try {
    if (pending.request) {
      const turn = await startTurn(pending.threadId, pending.request)
      if (turn?.thread_id === pending.threadId && !input.voice?.signal.aborted) {
        input.voice?.onStarted(pending.threadId, turn.turn_id)
      }
    } else if (input.goal) await controlGoal(pending.threadId, input.goal)
    setPendingFirstTurn(null)
    return pending.threadId
  } catch (error) {
    setPendingFirstTurn({ ...pending, status: await inspect(pending) })
    throw error
  }
}
