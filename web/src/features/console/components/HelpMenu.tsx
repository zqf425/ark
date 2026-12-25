/**
 * Top-bar help menu: read-only runtime version plus "open logs folder".
 *
 * Version comes from the store written by useRuntimeStatus (the status bar
 * already runs that poller, so this menu never polls on its own). Closing on
 * outside pointerdown / Escape is local state only; Escape is deliberately not
 * stopped from bubbling so ConsoleShell can also close its palette.
 */
import { useEffect, useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { useI18n } from '../../../shared/i18n'
import { Icon, useToast } from '../../../shared/ui'
import { useCodeSessionStore } from '../../code-session/state/store'
import { openLogDir } from '../api/help-api'

export function HelpMenu(): JSX.Element {
  const { t } = useI18n()
  const { push } = useToast()
  const runtimeVersion = useCodeSessionStore((s) => s.runtimeVersion)
  const healthVersion = useCodeSessionStore((s) => s.healthVersion)
  const [open, setOpen] = useState(false)
  const [pending, setPending] = useState(false)
  const rootRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const onPointerDown = (event: PointerEvent): void => {
      if (rootRef.current && event.target instanceof Node && !rootRef.current.contains(event.target)) {
        setOpen(false)
      }
    }
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  const version = runtimeVersion ?? healthVersion

  const onOpenLogs = async (): Promise<void> => {
    if (pending) return
    setPending(true)
    setOpen(false)
    try {
      const result = await openLogDir()
      push('success', t('console.help.openLogsSuccess'), result.path)
    } catch (error) {
      push('error', t('console.help.openLogsFailed'), describeError(error, t))
    } finally {
      setPending(false)
    }
  }

  return (
    <div className="console-help" ref={rootRef}>
      <button
        type="button"
        className="console-helpbtn"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t('console.top.help')}
        title={t('console.top.help')}
        onClick={() => setOpen((value) => !value)}
      >
        <Icon name="help" size={15} />
        <span className="console-helpbtn__label">{t('console.top.help')}</span>
      </button>

      {open ? (
        <div className="console-helpmenu" role="menu" aria-label={t('console.top.help')}>
          <div className="console-helpmenu__version" role="menuitem" aria-disabled="true">
            <span>{t('console.help.version')}</span>
            <span className="console-helpmenu__version-value">{version ?? '—'}</span>
          </div>
          <button
            type="button"
            role="menuitem"
            className="console-helpmenu__item"
            disabled={pending}
            onClick={() => void onOpenLogs()}
          >
            <Icon name="folder" size={14} />
            <span>{t('console.help.openLogs')}</span>
          </button>
        </div>
      ) : null}
    </div>
  )
}
