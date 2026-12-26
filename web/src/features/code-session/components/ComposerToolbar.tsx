import { useRef, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import type { ComposerDraft } from './ComposerEditor'
import type { ComposerFiles } from './ComposerAttachments'
import { useDismiss } from './use-composer-dismiss'

/** Where a draft goes while a turn is live: steer the current turn or hold it. */
export type RunningDeliveryMode = 'steer' | 'queue'

/** Round toolbar glyphs, drawn inline so no icon dependency is added. */
function SendGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" focusable="false">
      <path
        d="M4.5 12 20 4.5 15.5 20l-3.2-6.1L4.5 12Z"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function StopGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true" focusable="false">
      <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" />
    </svg>
  )
}

/** Delivery-mode glyphs for the running-action picker (fork = steer). */
function SteerGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true" focusable="false">
      <circle cx="6" cy="5.5" r="2.1" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <circle cx="6" cy="18.5" r="2.1" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <circle cx="18" cy="5.5" r="2.1" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <path d="M6 7.6v8.8M18 7.6v2.2c0 1.6-1.2 2.4-2.8 2.4H8.8" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
    </svg>
  )
}

/** Delivery-mode glyphs for the running-action picker (list = queue). */
function QueueGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true" focusable="false">
      <path d="M9 6.5h11M9 12h11M9 17.5h11" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" />
      <circle cx="4.4" cy="6.5" r="1.4" fill="currentColor" />
      <circle cx="4.4" cy="12" r="1.4" fill="currentColor" />
      <circle cx="4.4" cy="17.5" r="1.4" fill="currentColor" />
    </svg>
  )
}

function CaretGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="10" height="10" aria-hidden="true" focusable="false">
      <path d="m6 9.5 6 6 6-6" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  )
}

/** A thin arc that spins; the busy-state stand-in for the send glyph. */
function SpinnerGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" focusable="false" className="ark-composer__spinner">
      <path d="M12 3.5a8.5 8.5 0 1 1-8.5 8.5" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" />
    </svg>
  )
}

/**
 * The steer/queue chooser shown next to the send button while a turn is live
 * and the user has a draft. Its label doubles as the submit button's label, so
 * the two always name the same delivery channel. Owns only the open state;
 * the mode itself lives in the Composer so Enter submits through it too.
 */
export function DeliveryChooser({
  mode,
  onModeChange
}: {
  mode: RunningDeliveryMode
  onModeChange: (mode: RunningDeliveryMode) => void
}): JSX.Element {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  const rootRef = useRef<HTMLDivElement | null>(null)
  useDismiss(open, rootRef, () => setOpen(false))

  const label = mode === 'steer' ? t('canvas.composer.steer') : t('canvas.composer.queueSend')

  return (
    <div className="ark-composer__delivery" ref={rootRef}>
      <button
        type="button"
        className="ark-composer__delivery-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t('canvas.composer.deliveryAria')}
        title={t('canvas.composer.deliveryAria')}
        onClick={() => setOpen((value) => !value)}
      >
        {mode === 'steer' ? <SteerGlyph /> : <QueueGlyph />}
        <span className="ark-composer__delivery-label">{label}</span>
        <CaretGlyph />
      </button>
      {open ? (
        <div className="ark-composer__popover ark-composer__delivery-menu" role="menu">
          <button
            type="button"
            className="ark-composer__delivery-option"
            role="menuitemradio"
            aria-checked={mode === 'steer'}
            onClick={() => {
              onModeChange('steer')
              setOpen(false)
            }}
          >
            <SteerGlyph />
            <span className="ark-composer__delivery-text">
              <span className="ark-composer__delivery-title">{t('canvas.composer.steer')}</span>
              <span className="ark-composer__delivery-desc">{t('canvas.composer.steerDesc')}</span>
            </span>
            {mode === 'steer' ? <span className="ark-composer__delivery-check">✓</span> : null}
          </button>
          <button
            type="button"
            className="ark-composer__delivery-option"
            role="menuitemradio"
            aria-checked={mode === 'queue'}
            onClick={() => {
              onModeChange('queue')
              setOpen(false)
            }}
          >
            <QueueGlyph />
            <span className="ark-composer__delivery-text">
              <span className="ark-composer__delivery-title">{t('canvas.composer.queueSend')}</span>
              <span className="ark-composer__delivery-desc">{t('canvas.composer.queueSendDesc')}</span>
            </span>
            {mode === 'queue' ? <span className="ark-composer__delivery-check">✓</span> : null}
          </button>
        </div>
      ) : null}
    </div>
  )
}

export function InsertMenu({ disabled, files, menu }: {
  disabled: boolean
  files: Pick<ComposerFiles, 'fileRef' | 'pickFiles' | 'uploading'>
  menu: ComposerDraft['menu']
}): JSX.Element {
  const { t } = useI18n()
  const [menuOpen, setMenuOpen] = useState(false)
  const menuRef = useRef<HTMLDivElement | null>(null)
  useDismiss(menuOpen, menuRef, () => setMenuOpen(false))
  const { fileRef, pickFiles, uploading } = files
  const { insertGoal, toggleSkills, skillCount } = menu

  return (
    <>
      <input
        ref={fileRef}
        type="file"
        multiple
        hidden
        aria-hidden="true"
        onChange={(event) => void pickFiles(event.target.files)}
      />
      <div className="ark-composer__pick" ref={menuRef}>
        <button
          type="button"
          className="ark-composer__round"
          disabled={disabled}
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          aria-label={t('canvas.composer.menuAria')}
          title={t('canvas.composer.menuAria')}
          onClick={() => setMenuOpen((value) => !value)}
        >
          {uploading ? (
            <span className="ark-composer__round-text">…</span>
          ) : (
            <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" focusable="false">
              <path
                d="M12 5v14M5 12h14"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
              />
            </svg>
          )}
        </button>
        {menuOpen ? (
          <div className="ark-composer__popover" role="menu" aria-label={t('canvas.composer.menuAria')}>
            <button
              type="button"
              className="ark-composer__option"
              role="menuitem"
              disabled={uploading}
              onClick={() => {
                setMenuOpen(false)
                fileRef.current?.click()
              }}
            >
              {uploading ? t('canvas.composer.attachUploading') : t('canvas.composer.attach')}
            </button>
            <button type="button" className="ark-composer__option" role="menuitem" onClick={() => {
              setMenuOpen(false)
              insertGoal()
            }}>
              {t('workbench.plan.commandInsert')}
            </button>
            <button
              type="button"
              className="ark-composer__option"
              role="menuitem"
              onClick={() => {
                setMenuOpen(false)
                toggleSkills()
              }}
            >
              <span className="ark-composer__option-row">
                {t('canvas.composer.skills')}
                {skillCount > 0 ? <span className="ark-composer__option-badge">{skillCount}</span> : null}
              </span>
            </button>
          </div>
        ) : null}
      </div>
    </>
  )
}

/** Interrupt remains visible until the turn actually ends or the user starts a draft. */
export function ComposerAction({ interrupt, disabled, label, busy, onClick }: {
  interrupt: boolean
  disabled: boolean
  label: string
  busy: boolean
  onClick: () => void
}): JSX.Element {
  return (
    <button
      type="button"
      className={interrupt ? 'ark-composer__round ark-composer__round--stop' : 'ark-composer__sendbtn'}
      disabled={disabled}
      aria-label={label}
      title={label}
      onClick={onClick}
    >
      {interrupt ? <StopGlyph /> : busy ? <SpinnerGlyph /> : <SendGlyph />}
    </button>
  )
}
