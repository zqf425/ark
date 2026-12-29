/**
 * Global top bar for the VELOCITY HUD shell.
 *
 * Brand (home), the centred command field, then the two view controls:
 * light/dark and settings. Workspace and Git head moved to the status bar,
 * where the readout row already lives. Palette, appearance and chat backdrop
 * live in settings, so the top bar keeps only the controls used every day.
 *
 * The gear is view-aware: from the workbench it opens settings, from the
 * settings scene it flips back to the code workbench, so the same button is
 * always an exit, never a no-op self-link.
 */
import { useI18n } from '../../../shared/i18n'
import { BrandMark, Icon } from '../../../shared/ui'
import { useViewStore } from '../../shell'
import type { ConsoleMeta } from '../hooks/use-console-meta'
import { HelpMenu } from './HelpMenu'
import { AppMenu } from './AppMenu'
import type { PageSpec } from '../../../shared/contracts'

export function ConsoleTopBar({ pages }: { meta: ConsoleMeta; pages: PageSpec[] }): JSX.Element {
  const { t, theme, setTheme } = useI18n()
  const setView = useViewStore((s) => s.setView)
  const view = useViewStore((s) => s.view)
  const toggleCommand = useViewStore((s) => s.toggleCommand)

  const onSettings = view === 'settings'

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
        {pages.length > 0 && <AppMenu pages={pages} />}
        <HelpMenu />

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
      </div>
    </header>
  )
}
