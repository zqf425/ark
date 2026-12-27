import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { DictationPhase, DictationProvider } from '../../../shared/contracts'
import { desktopDictation } from '../../../shared/desktop'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'

const ERRORS = new Map<string, MessageKey>([
  ['busy', 'canvas.dictation.busy'],
  ['recognizer_missing', 'canvas.dictation.recognizerMissing'],
  ['microphone', 'canvas.dictation.microphone'],
  ['permission_denied', 'canvas.dictation.permissionDenied'],
  ['offline_unavailable', 'canvas.dictation.offlineUnavailable'],
  ['no_speech', 'canvas.dictation.noSpeech'],
  ['timeout', 'canvas.dictation.timeout']
])

let sessionNumber = 0
function newSessionId(): string {
  return globalThis.crypto?.randomUUID?.() ?? `voice-${Date.now().toString(36)}-${++sessionNumber}`
}

/** One pending start owns its result until completion, cancellation or editor replacement. */
export function useDictation(
  owner: string,
  append: (text: string) => void,
  reportError: (message: string | null) => void,
  provider: DictationProvider = desktopDictation
) {
  const [phase, setPhase] = useState<DictationPhase>('hidden')
  const sessionRef = useRef<{ id: string; stopping: boolean } | null>(null)
  const active = phase === 'listening' || phase === 'finishing'

  const release = useCallback((): void => {
    const session = sessionRef.current
    if (!session) return
    // Invalidate before notifying the host. Even a synchronous cancellation
    // rejection or late transcript can no longer touch a replacement draft.
    sessionRef.current = null
    void provider.stop(session.id, true).catch(() => {})
  }, [provider])

  useLayoutEffect(() => {
    let mounted = true
    setPhase('hidden')
    void provider.supported().then((supported) => {
      if (mounted && supported) setPhase('idle')
    }).catch(() => {}) // A shell predating the command is equivalent to an unsupported OS.
    return () => {
      mounted = false
      release()
    }
  }, [owner, provider, release])

  const cancel = useCallback(() => {
    if (!sessionRef.current) return
    release()
    setPhase('idle')
  }, [release])

  useEffect(() => {
    if (!active) return
    const onKey = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      cancel()
    }
    window.addEventListener('keydown', onKey, true)
    window.addEventListener('pagehide', cancel)
    return () => {
      window.removeEventListener('keydown', onKey, true)
      window.removeEventListener('pagehide', cancel)
    }
  }, [active, cancel])

  const fail = (reason: unknown): void => {
    const code = reason instanceof Error ? reason.message : String(reason)
    if (code !== 'cancelled') reportError(translateNow(ERRORS.get(code) ?? 'canvas.dictation.failed'))
  }

  const toggle = async (): Promise<void> => {
    const previous = sessionRef.current
    if (previous) {
      if (previous.stopping) return
      previous.stopping = true
      setPhase('finishing')
      try {
        // A successful stop only requests finalization. The original start
        // promise is the sole source of the transcript.
        await provider.stop(previous.id, false)
      } catch (reason) {
        if (sessionRef.current !== previous) return
        cancel()
        fail(reason)
      }
      return
    }
    const session = { id: newSessionId(), stopping: false }
    sessionRef.current = session
    setPhase('listening')
    reportError(null)
    try {
      const text = (await provider.start(session.id)).trim()
      if (sessionRef.current !== session) return
      if (text) append(text)
      else fail('no_speech')
    } catch (reason) {
      if (sessionRef.current === session) fail(reason)
    } finally {
      if (sessionRef.current === session) {
        sessionRef.current = null
        setPhase('idle')
      }
    }
  }

  return { active, phase, toggle, cancel }
}

type Voice = ReturnType<typeof useDictation>

export function DictationButton({ voice, disabled }: { voice: Voice; disabled: boolean }): JSX.Element | null {
  const { t } = useI18n()
  if (voice.phase === 'hidden') return null
  const finishing = voice.phase === 'finishing'
  const label = t(finishing ? 'canvas.dictation.finishing' : voice.active ? 'canvas.dictation.stop' : 'canvas.dictation.start')
  return (
    <button
      type="button"
      className="ark-composer__round ark-composer__dictation"
      aria-label={label}
      title={label}
      aria-pressed={voice.active}
      disabled={finishing || (!voice.active && disabled)}
      onClick={() => void voice.toggle()}
    >
      <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor"
        strokeWidth="1.8" strokeLinecap="round" aria-hidden="true" focusable="false">
        <rect x="9" y="2.5" width="6" height="12" rx="3" fill={voice.active ? 'currentColor' : 'none'} />
        <path d="M5.5 10v1.5a6.5 6.5 0 0 0 13 0V10M12 18v3.5m-3 0h6" />
      </svg>
    </button>
  )
}

export function DictationStatus({ voice }: { voice: Voice }): JSX.Element | null {
  const { t } = useI18n()
  if (!voice.active) return null
  return (
    <div className="ark-composer__dictation-status">
      <span role="status">{t(voice.phase === 'finishing' ? 'canvas.dictation.finishing' : 'canvas.dictation.listening')}</span>
      <button type="button" className="ark-linkbtn" onClick={voice.cancel}>{t('canvas.dictation.cancel')}</button>
    </div>
  )
}
