import { useEffect, type KeyboardEvent, type ReactNode } from 'react'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { Icon } from '../../../shared/ui'
import { useCodeSessionStore } from '../../code-session/state/store'
import { resizerKeyDelta, usePanelResizer, type ResizerAnchor } from './use-panel-resizer'
import '../workbench.css'

/**
 * A draggable 1px gutter that is also keyboard operable. `anchor` decides
 * which direction "wider" is: a right-anchored panel (the inspector) grows
 * when the user drags its left edge toward the left.
 */
function Resizer({
  width,
  setWidth,
  anchor,
  label,
  className
}: {
  width: number
  setWidth: (width: number) => void
  anchor: ResizerAnchor
  label: MessageKey
  className: string
}): JSX.Element {
  const { t } = useI18n()
  const { onPointerDown } = usePanelResizer(width, setWidth, anchor)
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    const delta = resizerKeyDelta(event.key, anchor)
    if (delta === null) return
    event.preventDefault()
    setWidth(width + delta)
  }

  return (
    <div
      className={`ark-resizer${className ? ` ${className}` : ''}`}
      role="separator"
      aria-orientation="vertical"
      aria-label={t(label)}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
    />
  )
}

export type WorkbenchLayoutProps = {
  left: ReactNode
  center: ReactNode
  right: ReactNode
}

/**
 * Below this width the centre column cannot hold a readable conversation next
 * to both side columns (its own floor is 480px), so the thread list collapses
 * on the way in.
 */
const NARROW_WORKBENCH = '(max-width: 1020px)'

/**
 * The narrow auto-collapse fires at most once per page session. Layout state
 * lives in the store and survives unmounting (settings is a full-screen scene
 * under the same shell), so an effect-local flag would read coming back from
 * settings as a fresh entry into the narrow range and re-collapse a list the
 * user had already re-opened.
 */
let narrowAutoCollapseFired = false

/** At and above this width the chat still has room beside both columns. */
const WIDE_WORKBENCH = '(min-width: 1381px)'
/** Same one-shot rule for the initial wide-screen inspector. */
let wideInspectorAutoOpenFired = false

/**
 * Workbench scene of the approved ARK Console shell: thread list, conversation
 * and the resident inspector side by side. The inspector is a column, not the
 * old floating drawer — it stays mounted while collapsed via `hidden` so panel
 * drafts and server read models survive a toggle.
 */
export function WorkbenchLayout({ left, center, right }: WorkbenchLayoutProps): JSX.Element {
  const { t } = useI18n()
  const leftWidth = useCodeSessionStore((s) => s.leftWidth)
  const rightWidth = useCodeSessionStore((s) => s.rightWidth)
  const rightCollapsed = useCodeSessionStore((s) => s.rightCollapsed)
  const leftCollapsed = useCodeSessionStore((s) => s.leftCollapsed)
  const setLeftWidth = useCodeSessionStore((s) => s.setLeftWidth)
  const setRightWidth = useCodeSessionStore((s) => s.setRightWidth)
  const toggleLeft = useCodeSessionStore((s) => s.toggleLeft)
  const toggleRight = useCodeSessionStore((s) => s.toggleRight)

  // Auto-collapse only on the way *into* the narrow range, and never expand
  // again: a user who re-opens the list in a narrow window keeps that choice,
  // and an effect that toggles on every render would fight them. The "already
  // collapsed once" fact outlives this component, so leaving the workbench for
  // settings and coming back cannot re-collapse the list either.
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return
    const query = window.matchMedia(NARROW_WORKBENCH)
    const apply = (narrow: boolean): void => {
      if (!narrow || narrowAutoCollapseFired) return
      narrowAutoCollapseFired = true
      const state = useCodeSessionStore.getState()
      if (!state.leftCollapsed) state.toggleLeft()
    }
    apply(query.matches)
    const onChange = (event: MediaQueryListEvent): void => apply(event.matches)
    query.addEventListener('change', onChange)
    return () => query.removeEventListener('change', onChange)
  }, [])

  // The design's wide workbench is a three-column skeleton. On a fresh page at
  // desktop width the inspector starts open; it is still a user choice from
  // then on, and a single fire per page session keeps settings round-trips from
  // reopening a column the user deliberately collapsed.
  useEffect(() => {
    if (wideInspectorAutoOpenFired || typeof window.matchMedia !== 'function') return
    if (!window.matchMedia(WIDE_WORKBENCH).matches) return
    wideInspectorAutoOpenFired = true
    const state = useCodeSessionStore.getState()
    if (state.rightCollapsed) state.toggleRight()
  }, [])

  return (
    <div
      className="console-workbench"
      style={{ '--ark-left': `${leftWidth}px`, '--ark-right': `${rightWidth}px` } as React.CSSProperties}
    >
      {leftCollapsed ? (
        <button
          type="button"
          className="console-sidebar-tab"
          aria-label={t('workbench.layout.showThreads')}
          title={t('workbench.layout.showThreads')}
          onClick={toggleLeft}
        >
          ‹
        </button>
      ) : (
        <>
          <div className="console-col console-col--left">{left}</div>
          <Resizer
            width={leftWidth}
            setWidth={setLeftWidth}
            anchor="left"
            label="workbench.layout.resizeLeft"
            className="console-left-resizer"
          />
        </>
      )}

      <div className="console-col console-col--center">
        {rightCollapsed ? (
          <button
            type="button"
            className="console-inspector-toggle"
            title={t('console.inspector.expand')}
            aria-label={t('console.inspector.expand')}
            aria-expanded={false}
            onClick={toggleRight}
          >
            <Icon name="panel" size={14} />
          </button>
        ) : null}
        {center}
      </div>

      {!rightCollapsed ? (
        <Resizer
          width={rightWidth}
          setWidth={setRightWidth}
          anchor="right"
          label="workbench.layout.resizeRight"
          className="console-inspector-resizer"
        />
      ) : null}
      <aside
        id="ark-context-drawer"
        className="console-inspector"
        hidden={rightCollapsed}
        aria-label={t('console.inspector.title')}
      >
        <div className="console-inspector__head">
          <span className="console-inspector__title">{t('console.inspector.title')}</span>
          <InspectorSessionSummary />
          <span className="console-inspector__grow" />
          <button
            type="button"
            className="console-iconbtn"
            title={t('console.inspector.collapse')}
            aria-label={t('console.inspector.collapse')}
            aria-expanded
            onClick={toggleRight}
          >
            <Icon name="panel" size={14} />
          </button>
        </div>
        <div className="console-inspector__body">{right}</div>
      </aside>
    </div>
  )
}


/** Current-session context in the inspector header; reads store only. */
function InspectorSessionSummary(): JSX.Element | null {
  const { t } = useI18n()
  const threadId = useCodeSessionStore((s) => s.activeThreadId)
  const threads = useCodeSessionStore((s) => s.threads)
  if (!threadId) return null
  const thread = threads.find((row) => row.thread_id === threadId)
  if (!thread) return <span className="console-inspector__summary">{t('workbench.noThreadTitle')}</span>
  return (
    <span className="console-inspector__summary" title={thread.title}>
      {thread.title || t('thread.row.untitled')}
    </span>
  )
}
