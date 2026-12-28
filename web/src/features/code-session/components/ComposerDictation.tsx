import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { DictationPhase, DictationProgress, DictationProvider } from '../../../shared/contracts'
import { desktopDictation } from '../../../shared/desktop'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { Button, useToast } from '../../../shared/ui'
import { VoicePlaybackSwitch } from './ComposerVoice'
import type { VoiceChat } from './use-voice-chat'

const ERRORS = new Map<string, MessageKey>([
  ['busy', 'canvas.dictation.busy'],
  ['recognizer_missing', 'canvas.dictation.recognizerMissing'],
  ['microphone', 'canvas.dictation.microphone'],
  ['permission_denied', 'canvas.dictation.permissionDenied'],
  ['offline_unavailable', 'canvas.dictation.offlineUnavailable'],
  ['service_auth', 'canvas.dictation.serviceAuth'],
  ['service_unavailable', 'canvas.dictation.serviceUnavailable'],
  ['service_rejected', 'canvas.dictation.serviceRejected'],
  ['service_response', 'canvas.dictation.serviceResponse'],
  ['settings_unavailable', 'canvas.dictation.settingsUnavailable'],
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
  const { push } = useToast()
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

  const markFinishing = useCallback((id: string): boolean => {
    const session = sessionRef.current
    if (!session || session.id !== id || session.stopping) return false
    session.stopping = true
    setPhase('finishing')
    return true
  }, [])

  const finish = async (): Promise<void> => {
    const previous = sessionRef.current
    if (!previous || !markFinishing(previous.id)) return
    try {
      // Only the original start promise owns the final text.
      await provider.stop(previous.id, false)
    } catch (reason) {
      if (sessionRef.current !== previous) return
      cancel()
      fail(reason)
    }
  }

  // A silent interval may rearm a conversation. Null always ends the session.
  const capture = async (continuous: boolean): Promise<string | null> => {
    if (sessionRef.current || phase === 'hidden') return null
    const session = { id: newSessionId(), stopping: false }
    sessionRef.current = session
    setPhase('listening')
    reportError(null)
    try {
      const text = (await provider.start(session.id)).trim()
      if (sessionRef.current !== session) return null
      if (!continuous && !text) fail('no_speech')
      return text
    } catch (reason) {
      if (sessionRef.current !== session) return null
      if (continuous && (reason instanceof Error ? reason.message : reason) === 'no_speech') return ''
      fail(reason)
      return null
    } finally {
      if (sessionRef.current === session) {
        sessionRef.current = null
        setPhase('idle')
      }
    }
  }

  const toggle = async (): Promise<void> => {
    if (sessionRef.current) return finish()
    const text = await capture(false)
    if (text) {
      append(text)
      push('success', translateNow('canvas.dictation.inserted'))
    }
  }

  return { active, phase, toggle, cancel, capture, finish, provider, markFinishing, sessionId: sessionRef.current?.id }
}

export type Voice = ReturnType<typeof useDictation>

export function DictationButton({ voice, disabled, inConversation }: {
  voice: Voice
  disabled: boolean
  inConversation?: boolean
}): JSX.Element | null {
  const { t } = useI18n()
  if (voice.phase === 'hidden') return null
  const active = voice.active && !inConversation
  const finishing = voice.phase === 'finishing'
  const label = t(finishing && !inConversation ? 'canvas.dictation.finishing' : active ? 'canvas.dictation.stop' : 'canvas.dictation.start')
  return (
    <button
      type="button"
      className="ark-composer__round ark-composer__dictation"
      aria-label={label}
      title={label}
      aria-pressed={active}
      disabled={inConversation || finishing || (!active && disabled)}
      onClick={() => void voice.toggle()}
    >
      <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor"
        strokeWidth="1.8" strokeLinecap="round" aria-hidden="true" focusable="false">
        {active ? <rect x="5" y="5" width="14" height="14" rx="2" fill="currentColor" /> : (
          <>
            <rect x="9" y="2.5" width="6" height="12" rx="3" />
            <path d="M5.5 10v1.5a6.5 6.5 0 0 0 13 0V10M12 18v3.5m-3 0h6" />
          </>
        )}
      </svg>
    </button>
  )
}

const POLL_MS = 90
const SAMPLE_COUNT = 40

/** Keep the high-frequency state in the live strip, away from the editor and the store. */
function useProgress(voice: Voice, id: string) {
  const { provider, phase, markFinishing } = voice
  const [sample, setSample] = useState<DictationProgress | null>(null)
  const [levels, setLevels] = useState<number[]>([])
  const [legacy, setLegacy] = useState(!provider.progress)

  useEffect(() => {
    if (phase !== 'listening' || !provider.progress) return
    let closed = false
    const poll = async (): Promise<void> => {
      try {
        const next = await provider.progress?.(id)
        if (closed) return
        if (next) {
          setSample(next)
          setLevels((history) => [...history.slice(1 - SAMPLE_COUNT), next.level])
          if (next.phase === 'finishing') {
            markFinishing(id)
            return
          }
        }
      } catch {
        // Older shells can transcribe normally but do not expose progress.
        if (!closed) setLegacy(true)
        return
      }
      timer = window.setTimeout(poll, POLL_MS)
    }
    let timer = window.setTimeout(poll, POLL_MS)
    return () => {
      closed = true
      window.clearTimeout(timer)
    }
  }, [id, phase, provider, markFinishing])
  return { sample, levels, legacy }
}

function elapsed(ms: number): string {
  const seconds = Math.floor(ms / 1000)
  return [Math.floor(seconds / 60), seconds % 60].map((value) => String(value).padStart(2, '0')).join(':')
}

function Waveform({ levels }: { levels: number[] }): JSX.Element {
  const { t } = useI18n()
  // Draw only observed samples, newest on the right. Silence leaves just the baseline.
  const bars = levels.map((level, index) => {
    if (!level) return ''
    const x = (SAMPLE_COUNT - levels.length + index) * 6 + 3
    const amplitude = 16 * Math.sqrt(level / 100)
    return `M${x} ${18 - amplitude}v${2 * amplitude}`
  }).join('')
  return (
    <svg className="ark-dictation__wave" viewBox="0 0 240 36" preserveAspectRatio="none"
      role="meter" aria-label={t('canvas.dictation.level')} aria-valuemin={0} aria-valuemax={100}
      aria-valuenow={levels.at(-1) ?? 0} stroke="currentColor" fill="none" focusable="false">
      <line x1="0" y1="18" x2="240" y2="18" strokeOpacity=".38" vectorEffect="non-scaling-stroke" />
      <path d={bars} strokeWidth="2.5" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
    </svg>
  )
}

type DictationStatusProps = { voice: Voice; chat?: VoiceChat }

function LiveDictation({ voice, id, chat }: DictationStatusProps & { id: string }): JSX.Element {
  const { t } = useI18n()
  const { sample, levels, legacy } = useProgress(voice, id)
  const finishing = voice.phase === 'finishing'
  const preparing = !legacy && !sample
  const label = finishing ? 'canvas.dictation.finishing'
    : preparing ? 'canvas.dictation.preparing' : chat ? 'canvas.voice.listening' : 'canvas.dictation.listening'
  const hint = sample?.service
    ? (finishing ? 'canvas.dictation.serviceFinishing' : 'canvas.dictation.serviceHint')
    : finishing ? 'canvas.dictation.finalHint'
    : legacy ? 'canvas.dictation.manualHint'
      : preparing ? 'canvas.dictation.readyHint' : 'canvas.dictation.autoHint'
  return (
    <div className="ark-composer__dictation-status">
      <div className="ark-dictation__bar">
        <div className="ark-dictation__label">
          <span role="status">{t(label)}</span>
          {sample ? <time>{elapsed(sample.elapsedMs)}</time> : null}
        </div>
        {!legacy ? <Waveform levels={levels} /> : null}
        <div className="ark-dictation__actions">
          <Button size="sm" variant="ghost" className="ark-dictation__cancel" onClick={chat?.exit ?? voice.cancel}
            aria-keyshortcuts="Escape">{t(chat ? 'canvas.voice.exit' : 'canvas.dictation.cancel')}</Button>
          <Button size="sm" variant="danger" className="ark-dictation__finish" disabled={finishing}
            title={t(chat ? 'canvas.voice.finish' : 'canvas.dictation.stop')} onClick={() => void voice.finish()}>
            <span aria-hidden="true" />
            {t(chat ? 'canvas.voice.finish' : 'canvas.dictation.finish')}
          </Button>
        </div>
      </div>
      {sample?.preview && !sample.service ? (
        <div className="ark-dictation__preview">
          <span>{t('canvas.dictation.preview')}</span>
          <div><span>{sample.preview}</span></div>
        </div>
      ) : null}
      <div className="ark-dictation__footer">
        <span className="ark-dictation__hint">
          {chat ? t('canvas.voice.auto') : t(hint)}
          {chat && sample?.service ? ' ' + t('canvas.voice.service') : null}
          {chat?.silent ? ' ' + t('canvas.voice.silent') : null}
        </span>
        {chat ? <VoicePlaybackSwitch chat={chat} /> : null}
      </div>
    </div>
  )
}

export function DictationStatus({ voice, chat }: DictationStatusProps): JSX.Element | null {
  if (!voice.active || !voice.sessionId) return null
  return <LiveDictation key={voice.sessionId} voice={voice} id={voice.sessionId} chat={chat} />
}
