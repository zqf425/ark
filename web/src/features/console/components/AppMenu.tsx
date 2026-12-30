import { useEffect, useRef, useState } from 'react'
import type { PageSpec } from '../../../shared/contracts'
import { useI18n } from '../../../shared/i18n'
import { Icon } from '../../../shared/ui'
import { pageTitle } from '../../apps'
import { useViewStore } from '../../shell'

export function AppMenu({ pages }: { pages: PageSpec[] }): JSX.Element {
  const { t, locale } = useI18n()
  const openApp = useViewStore((s) => s.openApp)
  const setView = useViewStore((s) => s.setView)
  const [open, setOpen] = useState(false)
  const root = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const outside = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false)
    }
    document.addEventListener('pointerdown', outside)
    window.addEventListener('keydown', escape)
    return () => {
      document.removeEventListener('pointerdown', outside)
      window.removeEventListener('keydown', escape)
    }
  }, [open])

  if (!pages.length) return (
    <button type="button" className="console-helpbtn" onClick={() => setView('settings', 'plugins')}
      title={t('settings.nav.plugins.label')} aria-label={t('settings.nav.plugins.label')}>
      <Icon name="plugin" size={15} />
      <span className="console-helpbtn__label">{t('settings.nav.plugins.label')}</span>
    </button>
  )
  return (
    <div className="console-help" ref={root}>
      <button
        type="button" className="console-helpbtn" aria-haspopup="menu" aria-expanded={open}
        title={t('apps.title')} aria-label={t('apps.title')} onClick={() => setOpen(!open)}
      >
        <Icon name="layers" size={15} />
        <span className="console-helpbtn__label">{t('apps.title')}</span>
      </button>
      {open && (
        <div className="console-helpmenu console-app-menu" role="menu" aria-label={t('apps.title')}
          onClick={() => setOpen(false)}>
          {pages.map((page) => (
            <button type="button" role="menuitem" key={page.id} className="console-helpmenu__item"
              title={page.id} onClick={() => openApp(page.id)}>
              <Icon name="plugin" size={14} />
              <bdi>{pageTitle(page, locale)}</bdi>
            </button>
          ))}
          <button type="button" role="menuitem" className="console-helpmenu__item"
            onClick={() => setView('settings', 'plugins')}>
            <Icon name="settings" size={14} />
            {t('settings.nav.plugins.label')}
          </button>
        </div>
      )}
    </div>
  )
}
