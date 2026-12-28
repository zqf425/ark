import { useI18n } from '../../../shared/i18n'
import { Button } from '../../../shared/ui'
import type { VoiceChat } from './use-voice-chat'

/** Rightmost action when the desktop editor has no sendable content. */
export function VoiceButton({ chat, disabled }: { chat: VoiceChat; disabled: boolean }): JSX.Element {
  const { t } = useI18n()
  const label = t(chat.active ? 'canvas.voice.exit' : 'canvas.voice.start')
  return (
    <button type="button" className="ark-composer__voice" title={label}
      aria-label={label} aria-pressed={chat.active} onClick={chat.toggle}
      disabled={!chat.active && (disabled || chat.blocked)}>
      <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor"
        strokeWidth="1.9" strokeLinecap="round" aria-hidden="true" focusable="false">
        {chat.active
          ? <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" stroke="none" />
          : <path d="M3 10v4 M7.5 6v12 M12 3v18 M16.5 7v10 M21 10v4" />}
      </svg>
    </button>
  )
}

export function VoicePlaybackSwitch({ chat }: { chat: VoiceChat }): JSX.Element {
  const { t } = useI18n()
  const label = t('canvas.voice.readAloudSession')
  return (
    <button type="button" className="ark-voice-playback" role="switch"
      aria-label={label} aria-checked={chat.voiceReadAloud} title={label} onClick={chat.toggleReadAloud}>
      {t('canvas.voice.readAloud')}
      <span aria-hidden="true" />
    </button>
  )
}

/** Playback and waiting keep an explicit exit even while the server is busy. */
export function VoiceStatus({ chat, live }: { chat: VoiceChat; live: boolean }): JSX.Element | null {
  const { t } = useI18n()
  if (!chat.phase || chat.phase === 'listening') return null
  return (
    <div className="ark-composer__dictation-status">
      <div className="ark-dictation__bar">
        <div className="ark-dictation__label" role="status">{t(`canvas.voice.${chat.phase}`)}</div>
        <div className="ark-dictation__actions">
          {chat.phase === 'speaking' || (chat.phase === 'waiting' && live) ? (
            <Button size="sm" variant="ghost" onClick={chat.listen}>
              {t(chat.phase === 'speaking' ? 'canvas.voice.skip' : 'canvas.voice.add')}
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" onClick={chat.exit} aria-keyshortcuts="Escape">
            {t('canvas.voice.exit')}
          </Button>
          <VoicePlaybackSwitch chat={chat} />
        </div>
      </div>
    </div>
  )
}
