/**
 * The session and new-task composers share the editor and submit path. The
 * runtime owns messages and turn lifetimes; only drafts and queued text live
 * in the per-thread store. `ThreadStream` remounts by thread id.
 */
import { memo, useEffect, useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import type { GoalControlRequest } from '../../../shared/contracts'
import { useI18n } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { associateAttachment } from '../api/attachments-api'
import type { VoiceStart } from '../first-turn'
import { useTurn } from '../hooks/use-turn'
import { commandErrorKey } from '../state/runtime-slice'
import { useCodeSessionStore } from '../state/store'
import { canEditComposer, canSendToThread, threadReady } from './composer-availability'
import { ComposerAttachments, useComposerAttachments } from './ComposerAttachments'
import { DictationButton, DictationStatus, useDictation } from './ComposerDictation'
import { VoiceButton, VoiceStatus } from './ComposerVoice'
import { useVoiceChat } from './use-voice-chat'
import { ComposerEditor, useComposerDraft } from './ComposerEditor'
import { ComposerQueue } from './ComposerQueue'
import { AutonomyPicker, WorkspacePicker, ContextRing, ModelPicker, type RuntimePickerProps } from './ComposerRuntimeControls'
import { ComposerAction, DeliveryChooser, InsertMenu, type RunningDeliveryMode } from './ComposerToolbar'
import { submitGoalCommand } from './goal-command'
import { composeWithSkills } from './skill-mention'

export { NEW_TASK_DRAFT_KEY } from '../state/runtime-slice'

/**
 * The composer's deliver action. With a thread it is the ordinary turn start /
 * steer path; on the new-task page (`threadId = null` + `onPendingStart`) it
 * creates the thread first and then starts its first turn.
 */
export type ComposerSubmit = (
  text: string, attachmentIds: string[], goal?: GoalControlRequest,
  voice?: VoiceStart
) => Promise<boolean>

type ComposerProps = RuntimePickerProps & { onPendingStart?: ComposerSubmit }

export const Composer = memo(function Composer({ onPendingStart, ...runtime }: ComposerProps): JSX.Element {
  const { t } = useI18n()
  const { threadId } = runtime
  const sendKey = commandErrorKey(threadId)
  const sending = useCodeSessionStore((s) => Boolean(s.sendingByThread[sendKey]))
  const setThreadSending = useCodeSessionStore((s) => s.setThreadSending)
  const streamStatus = useCodeSessionStore((s) => threadId && threadReady(s, threadId) ? 'open' : 'closed')
  const commandError = useCodeSessionStore((s) => s.commandErrorByThread[sendKey] ?? null)
  const setThreadCommandError = useCodeSessionStore((s) => s.setThreadCommandError)
  const reportError = (message: string | null): void => setThreadCommandError(sendKey, message)

  // A new task has no SSE stream yet. The live state stays set even during
  // an interrupt request, when canInterrupt is already false.
  const pendingStart = threadId === null && onPendingStart !== undefined
  const inputDisabled = !pendingStart && !canEditComposer(threadId, sending)
  const targetTurn = useCodeSessionStore((s) => threadId && s.activeTurnId)
  const live = Boolean(targetTurn)
  const interrupting = useCodeSessionStore((s) => s.interrupting)
  const { send, steer, interrupt, canInterrupt } = useTurn(threadId)
  const draft = useComposerDraft(threadId)
  const voice = useDictation(sendKey, draft.appendDictation, reportError)
  const { draftText, selectedSkills, goalCommand } = draft
  const files = useComposerAttachments(threadId, inputDisabled, reportError)
  const sendDisabled = !canSendToThread(threadId, sending, streamStatus, pendingStart, files.uploading)
  const hasText = !!draftText.trim()
  const hasInput = hasText || files.attachments.length > 0 || selectedSkills.length > 0
  const chat = useVoiceChat({
    threadId, turnId: targetTurn, send, steer, first: onPendingStart,
    mic: voice, occupied: hasInput || files.uploading,
    ready: pendingStart || streamStatus === 'open'
  })
  const submitting = useRef(false)
  const [deliveryMode, setDeliveryMode] = useState<RunningDeliveryMode>('steer')
  const queueMessage = useCodeSessionStore((s) => s.queueMessage)

  useEffect(() => {
    if (!live || !draftText.trim()) setDeliveryMode('steer')
  }, [live, draftText])

  const deliver = async (ids: string[]): Promise<boolean> => {
    if (goalCommand) {
      if (ids.length) {
        reportError(t('workbench.plan.commandAttachments'))
        return false
      }
      return submitGoalCommand(goalCommand, threadId, selectedSkills, onPendingStart)
    }
    // The runtime requires non-empty text, even for a message with only files.
    const body = !hasText && ids.length ? t('canvas.composer.attachmentOnly') : draftText
    const text = composeWithSkills(selectedSkills, body)
    if (!threadId) return onPendingStart ? onPendingStart(text, ids) : false

    // Never reinterpret a steer as a new task (or the reverse) while linking files.
    const owner = useCodeSessionStore.getState().detailOwner
    const stillCurrent = (): boolean => {
      const state = useCodeSessionStore.getState()
      return threadReady(state, threadId) && state.detailOwner === owner && state.activeTurnId === targetTurn
    }
    for (const id of ids) {
      if (!stillCurrent()) break
      await associateAttachment(threadId, id)
    }
    if (!stillCurrent()) {
      reportError(t('canvas.composer.targetChanged'))
      return false
    }
    const dispatch = targetTurn ? steer : send
    return (await dispatch(text, ids)) === 'accepted'
  }

  const submit = async (): Promise<void> => {
    if (voice.active || chat.active || sendDisabled || submitting.current || !hasInput) return
    if (hasText && !goalCommand && threadId && live && deliveryMode === 'queue') {
      queueMessage(threadId, composeWithSkills(selectedSkills, draftText.trim()))
      draft.consume()
      return
    }
    const ids = files.attachments.map((picked) => picked.id)
    submitting.current = true
    setThreadSending(sendKey, true)
    try {
      if (!await deliver(ids)) return
      draft.consume()
      files.remove(ids)
      reportError(null)
    } catch (error) {
      reportError(describeError(error, translateNow))
    } finally {
      setThreadSending(sendKey, false)
      submitting.current = false
    }
  }

  const showVoice = voice.phase !== 'hidden' && !hasInput && !files.uploading && (!voice.active || chat.active)
  const showInterrupt = live && !hasInput
  const actionLabel = showInterrupt
    ? t('canvas.composer.interrupt')
    : goalCommand
      ? t('workbench.plan.commandSend')
      : pendingStart
        ? t('canvas.composer.newTaskSend')
        : live
          ? t(!hasText || deliveryMode === 'steer' ? 'canvas.composer.steer' : 'canvas.composer.queueSend')
          : t('canvas.composer.send')

  return (
    <div className="ark-composer">
      {commandError ? (
        <div className="ark-composer__error" role="alert">
          <span>{commandError}</span>
          <button type="button" className="ark-composer__dismiss" onClick={() => reportError(null)}>
            ×
          </button>
        </div>
      ) : null}

      <ComposerQueue
        threadId={threadId} send={send} submitting={submitting}
        ready={!voice.active && !chat.active && !live && !sending && streamStatus === 'open'}
      />
      <div
        className={files.dragOver ? 'ark-composer__box is-dragover' : 'ark-composer__box'}
        {...files.dropTarget}
      >
        <ComposerAttachments files={files} />
        <ComposerEditor
          draft={draft} threadId={threadId} live={live} pendingStart={pendingStart}
          inputDisabled={inputDisabled} onPaste={files.onPaste} onSubmit={submit}
        />
        <DictationStatus voice={voice} endChat={chat.active ? chat.exit : undefined} silent={chat.active && chat.silent} />
        <VoiceStatus chat={chat} live={live} />
        <div className="ark-composer__actions">
          <div className="ark-composer__tools">
            <InsertMenu disabled={inputDisabled} files={files} menu={draft.menu} />
            <DictationButton voice={voice} disabled={inputDisabled || sending} inConversation={chat.active} />
            <AutonomyPicker {...runtime} />
          </div>
          <div className="ark-composer__send">
            <WorkspacePicker {...runtime} />
            <ModelPicker {...runtime} />
            <ContextRing threadId={threadId} stagedRuntime={runtime.stagedRuntime} />
            {live && hasText && !goalCommand ? (
              <DeliveryChooser mode={deliveryMode} onModeChange={setDeliveryMode} />
            ) : null}
            {showInterrupt ? (
              <ComposerAction interrupt busy={false} disabled={!canInterrupt || interrupting}
                label={actionLabel} onClick={() => { chat.exit(); void interrupt() }} />
            ) : null}
            {showVoice ? (
              <VoiceButton chat={chat} disabled={sending || interrupting} />
            ) : !showInterrupt ? (
              <ComposerAction interrupt={false} busy={sending} disabled={voice.active || sendDisabled || !hasInput}
                label={actionLabel} onClick={submit} />
            ) : null}
          </div>
        </div>
      </div>
    </div>
  )
})
