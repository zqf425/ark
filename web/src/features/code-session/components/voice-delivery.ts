import { translateNow } from '../../../shared/i18n/current'
import type { TurnApi } from '../hooks/use-turn'
import { commandErrorKey, nextTurnRequestId } from '../state/runtime-slice'
import { useCodeSessionStore as store } from '../state/store'
import type { ComposerSubmit } from './Composer'
import { threadReady } from './composer-availability'

export type VoiceTarget = {
  threadId: string | null
  turnId: string | null
  first?: ComposerSubmit
  send: TurnApi['send']
  steer: TurnApi['steer']
}

// The first POST moves the composer from New to Code. Only that immediate mount
// can claim the acknowledged turn. Never persist permission to reopen the mic.
type VoiceHandoff = { thread: string; turn: string; expires: number; readAloudOverride: boolean | undefined }
let handoff: VoiceHandoff | undefined

/** Consume the first-turn receipt only on the destination editor. */
export function claimVoiceTurn(thread: string): VoiceHandoff | undefined {
  const pending = handoff
  handoff = undefined
  return pending?.thread === thread && pending.expires >= Date.now() ? pending : undefined
}

/** Return the expected reply id, or end this editor's conversation on failure/navigation. */
export async function deliverSpeech(
  target: VoiceTarget,
  text: string,
  signal: AbortSignal,
  getReadAloudOverride: () => boolean | undefined
): Promise<string | null> {
  const { threadId, turnId } = target
  const state = store.getState()
  const key = commandErrorKey(threadId)
  if (signal.aborted || state.drafts[key]?.trim() || state.sendingByThread[key]) return null
  if (!threadId && state.pendingFirstTurn) return null
  if (threadId && (!threadReady(state, threadId) || state.activeTurnId !== turnId)) {
    state.setDraft(key, text)
    state.setThreadCommandError(key, translateNow('canvas.composer.targetChanged'))
    return null
  }

  let accepted = false
  let replyId = turnId
  state.setThreadSending(key, true)
  try {
    if (!threadId) {
      if (!target.first) return null
      accepted = await target.first(text, [], undefined, {
        signal,
        onStarted(thread, turn) {
          // The user can switch playback while the first request is pending.
          if (signal.aborted) return
          handoff = { thread, turn, expires: Date.now() + 5000, readAloudOverride: getReadAloudOverride() }
        }
      })
    } else if (turnId) {
      accepted = await target.steer(text, []) === 'accepted'
    } else {
      accepted = await target.send(text, [], nextTurnRequestId(), (id) => { replyId = id }) === 'accepted'
    }
    return accepted ? replyId : null
  } finally {
    state.setThreadSending(key, false)
    // Never re-submit an uncertain delivery or overwrite an edit made while sending.
    if (!accepted && !store.getState().drafts[key]?.trim()) state.setDraft(key, text)
  }
}

/** Only the final assistant message of this specific turn may be read aloud. */
export function finalReply(turnId: string): string {
  const { itemOrder, itemsById } = store.getState()
  for (let i = itemOrder.length - 1; i >= 0; i--) {
    const item = itemsById[itemOrder[i]!]
    if (item?.turn_id === turnId && item.kind === 'assistant_message' && item.status === 'completed') {
      return item.text?.trim() ?? ''
    }
  }
  return ''
}
