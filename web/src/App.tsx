/**
 * App composition for the approved ARK Console shell (proposal A).
 *
 * The shell owns the top bar, activity rail and status bar; this file only
 * picks the scene that renders in the stage and keeps the one thread-stream
 * hook mounted across scene changes. No fetch, no event interpretation, no
 * styling decisions beyond choosing a scene.
 */
import {
  selectThread,
  useActiveThreadId,
  useActiveChildCount,
  useThreadList,
  useThreadStream,
  ThreadListPanel,
  ThreadStream
} from './features/code-session'
import { useLayoutStore, useViewStore } from './features/shell'
import { useEffect, useRef } from 'react'
import { EmptyState, ErrorBoundary } from './shared/ui'
import { desktopRuntimeConflict } from './shared/desktop'
import { useI18n } from './shared/i18n'
import { PanelSlot, WorkbenchLayout } from './features/workbench'
import { SettingsPage } from './features/settings'
import { AppHost, appPages } from './features/apps'
import { useCapabilities } from './features/runtime'
import {
  ConsoleShell,
  NewTaskPage,
  ReviewPage,
  useConsoleMeta
} from './features/console'

/**
 * Delegation becomes visible: the first live subagent opens the inspector on
 * its tab (explicit `openPanel` intent, like selecting a file). Later activity
 * only bumps the badge — the open/collapsed choice stays with the user, and a
 * count that returns to zero never closes anything.
 */
function useSubagentAutoReveal(): void {
  const activeCount = useActiveChildCount()
  const openPanel = useLayoutStore((s) => s.openPanel)
  const rightCollapsed = useLayoutStore((s) => s.rightCollapsed)
  const everActive = useRef(false)

  useEffect(() => {
    if (activeCount > 0) {
      if (!everActive.current && rightCollapsed) {
        everActive.current = true
        openPanel('subagents')
      }
    } else {
      everActive.current = false
    }
  }, [activeCount, rightCollapsed, openPanel])
}

export function App(): JSX.Element {
  const conflict = desktopRuntimeConflict()
  const { t } = useI18n()
  if (!conflict) return <Workspace />
  const [expected, actual] = conflict
  return (
    <main className="ark-stream ark-stream--empty">
      <div className="ark-stream__emptycall" role="alert">
        <EmptyState
          title={t(actual ? 'console.runtime.versionConflict' : 'console.runtime.portConflict')}
          hint={actual ? t('console.runtime.versionHint', { expected, actual }) : t('console.runtime.portHint')}
        />
      </div>
    </main>
  )
}

function Workspace(): JSX.Element {
  const { t } = useI18n()
  const view = useViewStore((state) => state.view)
  const appPageId = useViewStore((state) => state.appPageId)
  const pages = appPages(useCapabilities().data)
  const activePage = pages.find((page) => page.id === appPageId)
  const activeThreadId = useActiveThreadId()
  const { refresh, create } = useThreadList()
  const meta = useConsoleMeta()
  useSubagentAutoReveal()

  // One bootstrap fetch. The stream hook below owns everything after that.
  useEffect(() => {
    void refresh()
  }, [refresh])

  useThreadStream(activeThreadId)

  return (
    <ConsoleShell meta={meta} pages={pages}>
      {view === 'app' ? (
        <ErrorBoundary label={t('apps.title')}>
          <AppHost page={activePage} onOpenThread={(threadId) => {
            selectThread(threadId)
            useViewStore.getState().setView('code')
            void refresh()
          }} />
        </ErrorBoundary>
      ) : view === 'settings' ? (
        <ErrorBoundary label={t('workbench.boundary.settings')}>
          <SettingsPage />
        </ErrorBoundary>
      ) : view === 'review' ? (
        <ErrorBoundary label={t('console.review.title')}>
          <ReviewPage />
        </ErrorBoundary>
      ) : view === 'new' ? (
        <ErrorBoundary label={t('console.new.title')}>
          <NewTaskPage meta={meta} />
        </ErrorBoundary>
      ) : (
        <WorkbenchLayout
          left={
            <ErrorBoundary label={t('workbench.boundary.threadList')}>
              <ThreadListPanel />
            </ErrorBoundary>
          }
          center={
            <ErrorBoundary label={t('workbench.boundary.stream')}>
              <ThreadStream threadId={activeThreadId} onCreateThread={create} />
            </ErrorBoundary>
          }
          right={
            <ErrorBoundary label={t('workbench.boundary.panel')}>
              <PanelSlot />
            </ErrorBoundary>
          }
        />
      )}
    </ConsoleShell>
  )
}
