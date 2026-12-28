import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { useCodeSessionStore as store } from '../state/store'
import { commandErrorKey } from '../state/runtime-slice'
import type { Voice } from './ComposerDictation'
import { claimVoiceTurn, deliverSpeech, finalReply, type VoiceTarget } from './voice-delivery'
import { speakReply } from './voice-playback'

type Stage =
  | { phase: 'connecting' | 'waiting'; turn: string }
  | { phase: 'listening' | 'sending' | 'speaking' }
type Options = VoiceTarget & { mic: Voice; occupied: boolean; ready: boolean }

function useExitControls(active: boolean, exit: () => void): void {
  useEffect(() => {
    if (!active) return
    const escape = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') exit()
    }
    const hidden = (): void => { if (document.hidden) exit() }
    window.addEventListener('keydown', escape, true)
    window.addEventListener('pagehide', exit)
    document.addEventListener('visibilitychange', hidden)
    return () => {
      window.removeEventListener('keydown', escape, true)
      window.removeEventListener('pagehide', exit)
      document.removeEventListener('visibilitychange', hidden)
    }
  }, [active, exit])
}

/** One foreground conversation. Captures are sequential and never overlap local playback. */
export function useVoiceChat(options: Options) {
  const { threadId, turnId, mic, occupied, ready } = options
  const { voiceReadAloud: defaultReadAloud } = useI18n()
  const [readAloudOverride, setReadAloudOverride] = useState<boolean>()
  const voiceReadAloud = readAloudOverride ?? defaultReadAloud
  const [stage, setStage] = useState<Stage | null>(null)
  const [silent, setSilent] = useState(false)
  const current = useRef<AbortController | null>(null)
  const latest = useRef({ options, readAloudOverride })
  const cancel = mic.cancel
  const expected = stage && 'turn' in stage ? stage.turn : null
  const result = store((s) => expected ? s.turnState[expected] : undefined)
  const pending = store((s) => !threadId && !!s.pendingFirstTurn)
  const blocked = occupied || !ready || pending
  useLayoutEffect(() => { latest.current = { options, readAloudOverride } })

  const exit = useCallback(() => {
    if (!current.current) return
    current.current.abort()
    current.current = null
    cancel()
    setReadAloudOverride(undefined)
    setStage(null)
  }, [cancel])

  useLayoutEffect(() => {
    // Claim once the editor survives StrictMode's setup/teardown probe.
    let closed = false
    void Promise.resolve().then(() => {
      if (closed || !threadId) return
      const handoff = claimVoiceTurn(threadId)
      if (handoff && !document.hidden) {
        current.current = new AbortController()
        setReadAloudOverride(handoff.readAloudOverride)
        setStage({ phase: 'connecting', turn: handoff.turn })
      }
    })
    return () => {
      closed = true
      exit()
    }
  }, [threadId, exit])
  useExitControls(!!stage, exit)

  useLayoutEffect(() => {
    if (stage && (occupied || (stage.phase !== 'connecting' && !ready))) exit()
  }, [occupied, ready, stage, exit])

  const listen = useCallback(() => {
    current.current?.abort()
    const controller = new AbortController()
    current.current = controller
    const { signal } = controller
    const capture = async (): Promise<void> => {
      if (signal.aborted) return
      const target = latest.current.options
      if (document.hidden || target.occupied || !target.ready) return exit()
      setStage({ phase: 'listening' })
      const text = await target.mic.capture(true)
      if (signal.aborted) return
      if (text === null) return exit()
      if (!text) {
        // A desktop capture ends after ten silent seconds, not the conversation.
        const clear = (): void => window.clearTimeout(timer)
        const timer = window.setTimeout(() => {
          signal.removeEventListener('abort', clear)
          void capture()
        }, 300)
        signal.addEventListener('abort', clear, { once: true })
        return
      }
      setStage({ phase: 'sending' })
      try {
        const turn = await deliverSpeech(target, text, signal, () => latest.current.readAloudOverride)
        if (signal.aborted) return
        if (turn) setStage({ phase: 'waiting', turn })
        else exit()
      } catch {
        if (signal.aborted) return
        store.getState().setThreadCommandError(commandErrorKey(target.threadId), translateNow('canvas.voice.failed'))
        exit()
      }
    }
    void capture()
  }, [exit])

  useEffect(() => {
    if (voiceReadAloud) return
    setSilent(false)
    // As with skipping, abort only our playback before rearming the mic.
    if (stage?.phase === 'speaking' && current.current) listen()
  }, [voiceReadAloud, stage?.phase, listen])

  useEffect(() => {
    if (stage?.phase !== 'connecting') return
    const timer = window.setTimeout(exit, 15_000)
    return () => window.clearTimeout(timer)
  }, [stage, exit])

  useEffect(() => {
    if (!stage || !('turn' in stage) || !ready || mic.phase !== 'idle') return
    const controller = current.current
    if (!controller || controller.signal.aborted) return
    if (turnId && turnId !== stage.turn) return exit()
    if (result === 'failed' || result === 'aborted' || result === 'aborting') return exit()
    if (stage.phase === 'connecting' && turnId === stage.turn) {
      setStage({ phase: 'waiting', turn: stage.turn })
      return
    }
    // A newly created thread may already be complete at the initial detail seed.
    if (stage.phase === 'waiting' && result !== 'completed') return
    const text = finalReply(stage.turn)
    // List refresh may select the new thread before its first turn is even registered.
    // Neither an open SSE stream nor an idle detail proves the voice request finished.
    if (result !== 'completed' && !text) return
    if (!voiceReadAloud || !text) return listen()
    setStage({ phase: 'speaking' })
    void speakReply(text, controller.signal).then((outcome) => {
      if (controller.signal.aborted) return
      setSilent(outcome === 'unavailable')
      listen()
    })
  }, [stage, ready, mic.phase, turnId, result, voiceReadAloud, exit, listen])

  const toggle = (): void => {
    if (current.current) return exit()
    if (blocked || mic.phase !== 'idle') return
    setSilent(false)
    listen()
  }
  const toggleReadAloud = (): void => setReadAloudOverride(!voiceReadAloud)
  return { phase: stage?.phase, active: !!stage, toggle, exit, listen, silent, blocked, voiceReadAloud, toggleReadAloud }
}

export type VoiceChat = ReturnType<typeof useVoiceChat>
