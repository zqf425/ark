/**
 * Global top bar for the VELOCITY HUD shell.
 *
 * Brand (home), the centred command field, then the run state and the three
 * view controls: palette popover, light/dark and settings. The palette popover
 * carries the six gradient identities and the mode segmented control, so the
 * most frequent appearance changes never require a trip to settings. Workspace
 * and Git head moved to the status bar, where the readout row already lives.
 *
 * The gear is view-aware: from the workbench it opens settings, from the
 * settings scene it flips back to the code workbench, so the same button is
 * always an exit, never a no-op self-link.
 */
import { useEffect, useRef, useState } from 'react'
import { useI18n, UI_ACCENTS, type MessageKey, type UiAccent } from '../../../shared/i18n'
import { BrandMark, Icon } from '../../../shared/ui'
import { useViewStore } from '../../workbench/state/view-slice'
import type { ConsoleMeta } from '../hooks/use-console-meta'

const ACCENT_LABEL_KEYS: Record<UiAccent, MessageKey> = {
  volt: 'settings.accent.velocity.volt',
  pulse: 'settings.accent.velocity.pulse',
  inferno: 'settings.accent.velocity.inferno',
  ultra: 'settings.accent.velocity.ultra',
  aurora: 'settings.accent.velocity.aurora',
  solar: 'settings.accent.velocity.solar'
}

export function ConsoleTopBar({ meta: _meta }: { meta: ConsoleMeta }): JSX.Element {
  const { t, theme, setTheme, accent, setAccent } = useI18n()
  const setView = useViewStore((s) => s.setView)
  const view = useViewStore((s) => s.view)
  const toggleCommand = useViewStore((s) => s.toggleCommand)
  const [paletteOpen, setPaletteOpen] = useState(false)
  const paletteRef = useRef<HTMLDivElement | null>(null)

  const onSettings = view === 'settings'

  useEffect(() => {
    if (!paletteOpen) return
    const onDown = (event: MouseEvent): void => {
      if (paletteRef.current && !paletteRef.current.contains(event.target as Node)) setPaletteOpen(false)
    }
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setPaletteOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [paletteOpen])

  return (
    <header className="console-topbar">
      <div className="console-topbar__brand">
        <button
          type="button"
          className="console-brand"
          onClick={() => setView('code')}
          aria-label={t('console.top.backToWorkbench')}
          title={t('console.top.backToWorkbench')}
        >
          <BrandMark size={30} />
          <span className="console-brand__word">
            ARK<span>.</span>
          </span>
        </button>
      </div>

      <button
        type="button"
        className="console-search"
        onClick={toggleCommand}
        aria-label={t('console.top.openCommand')}
        title={t('console.top.openCommand')}
      >
        <Icon name="search" size={14} />
        <span className="console-search__label">{t('console.top.search')}</span>
        <span className="console-search__keys">
          <kbd className="console-kbd">⌘</kbd>
          <kbd className="console-kbd">K</kbd>
        </span>
      </button>

      <div className="console-topbar__right">
        <div className="console-palette-wrap" ref={paletteRef}>
          <button
            type="button"
            className={`console-iconbtn${paletteOpen ? ' is-on' : ''}`}
            onClick={() => setPaletteOpen((value) => !value)}
            aria-label={t('settings.accent')}
            title={t('settings.accent')}
            aria-expanded={paletteOpen}
            aria-haspopup="dialog"
          >
            <Icon name="palette" size={16} />
          </button>
          {paletteOpen ? (
            <div className="console-palpop" role="dialog" aria-label={t('settings.accent')}>
              <div className="console-palpop__head">
                <span>{t('settings.accent')}</span>
                <span className="console-palpop__mode">{theme === 'dark' ? t('settings.theme.dark') : t('settings.theme.light')}</span>
              </div>
              <div className="console-palpop__list" role="radiogroup" aria-label={t('settings.accent')}>
                {UI_ACCENTS.map((id) => (
                  <button
                    key={id}
                    type="button"
                    role="radio"
                    aria-checked={accent === id}
                    className="console-palopt"
                    data-ark-accent={id}
                    onClick={() => setAccent(id)}
                  >
                    <span className="console-palopt__swatch" aria-hidden="true" />
                    <span className="console-palopt__name">{t(ACCENT_LABEL_KEYS[id])}</span>
                    <span className="console-palopt__check" aria-hidden="true">✓</span>
                  </button>
                ))}
              </div>
              <div className="console-palpop__foot">
                <span className="console-palpop__label">{t('settings.theme')}</span>
                <div className="console-mode-seg" role="group" aria-label={t('settings.theme')}>
                  <button
                    type="button"
                    className={theme === 'dark' ? 'is-active' : ''}
                    aria-pressed={theme === 'dark'}
                    onClick={() => setTheme('dark')}
                  >
                    <Icon name="moon" size={12} />
                    {t('settings.theme.dark')}
                  </button>
                  <button
                    type="button"
                    className={theme === 'light' ? 'is-active' : ''}
                    aria-pressed={theme === 'light'}
                    onClick={() => setTheme('light')}
                  >
                    <Icon name="sun" size={12} />
                    {t('settings.theme.light')}
                  </button>
                </div>
              </div>
              <button type="button" className="console-palpop__link" onClick={() => { setPaletteOpen(false); setView('settings') }}>
                {t('settings.appearance.title')}
                <Icon name="expand" size={12} />
              </button>
            </div>
          ) : null}
        </div>

        <button
          type="button"
          className="console-iconbtn"
          onClick={() => setTheme(theme === 'dark' ? 'light' : 'dark')}
          aria-label={t('console.top.theme')}
          title={t('console.top.theme')}
        >
          <Icon name={theme === 'dark' ? 'sun' : 'moon'} size={16} />
        </button>

        <button
          type="button"
          className="console-iconbtn"
          onClick={() => setView(onSettings ? 'code' : 'settings')}
          aria-label={onSettings ? t('console.top.backToWorkbench') : t('console.top.settings')}
          title={onSettings ? t('console.top.backToWorkbench') : t('console.top.settings')}
        >
          <Icon name={onSettings ? 'undo' : 'settings'} size={16} />
        </button>

        <span className="console-avatar" aria-hidden="true">AR</span>
      </div>
    </header>
  )
}
