import { useEffect, useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { translateNow } from '../../../shared/i18n/current'
import type { ThreadId, WorkspaceChangesResponse, WorkspaceDiff, WorkspaceDiffFile, WorkspaceView } from '../../../shared/contracts'
import { EmptyState, Icon } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import { useCodeSessionStore } from '../../code-session/state/store'
import { getChanges } from '../api/workbench-api'
import { changesSummary } from './changes-summary'
import { DiffView } from './DiffView'
import { getWorkspaceDiff, getWorkspaceView, switchWorkspace } from '../../settings/api/workspace-api'
import { workspaceDiffSummary } from './workspace-diff-summary'
import './workspace-status.css'

function describe(error: unknown): string {
  return describeError(error, translateNow)
}

/**
 * Trailing window for revision-driven workspace reloads. `workbenchRevision`
 * advances on every `tool_call_started`/`tool_call_finished`, and the Git
 * projection is a whole-workspace read, so a busy turn used to re-fetch it per
 * tool call. Coalescing keeps the panel correct (the last bump still reloads)
 * without paying a full diff read per call. Thread switches, the manual refresh
 * and a workspace switch reload immediately.
 */
const WORKSPACE_REFRESH_DEBOUNCE_MS = 400

export function ChangesPanel({ active = true }: { active?: boolean }): JSX.Element {
  const { t } = useI18n()
  const threadId = useCodeSessionStore((state) => state.activeThreadId)
  // Only events that can change a server-side workbench projection advance
  // this revision; `lastSeq` advances on every streamed token and would flood
  // the panel with HTTP reloads.
  const workbenchRevision = useCodeSessionStore((state) => state.workbenchRevision)
  const panelVisible = active
  const selectFile = useCodeSessionStore((state) => state.selectFile)
  const [data, setData] = useState<WorkspaceChangesResponse | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [workspaceView, setWorkspaceView] = useState<WorkspaceView | null>(null)
  const [workspaceDiff, setWorkspaceDiff] = useState<WorkspaceDiff | null>(null)
  const [workspaceError, setWorkspaceError] = useState<string | null>(null)
  const [workspaceDraft, setWorkspaceDraft] = useState('')
  const [workspaceOpen, setWorkspaceOpen] = useState(false)
  const [switching, setSwitching] = useState(false)
  /**
   * Which thread the rows and the newest changes request belong to.
   * Bookkeeping, never render input: the panel stays mounted across thread
   * switches while its rows are per-thread, so "these rows are A's" has to be an
   * explicit fact.
   */
  const [rowsFor, setRowsFor] = useState<ThreadId | null>(threadId)
  const latestLoad = useRef<{ threadId: ThreadId | null; ticket: number }>({ threadId, ticket: 0 })
  /** Newest workspace read, so a slower older response cannot repaint over it. */
  const latestWorkspace = useRef(0)
  const workspaceController = useRef<AbortController | null>(null)
  const workspaceTimer = useRef<number | null>(null)
  const workspaceSeen = useRef<{ threadId: ThreadId | null; revision: number } | null>(null)

  // Switching threads drops the previous thread's rows in the same commit, and
  // the thread change in `latestLoad` invalidates every request still in flight
  // for it.
  if (rowsFor !== threadId) {
    setRowsFor(threadId)
    setData(null)
    setError(null)
    latestLoad.current = { threadId, ticket: latestLoad.current.ticket + 1 }
  }

  /**
   * One changes request. A response paints only while it is still the newest
   * request for the thread on screen: a reload can otherwise resolve out of
   * order, and the previous thread's rows must never reappear over the current
   * one.
   */
  const load = (forThread: ThreadId, signal: AbortSignal): void => {
    const ticket = latestLoad.current.ticket + 1
    latestLoad.current = { threadId: forThread, ticket }
    const isCurrent = (): boolean => !signal.aborted && latestLoad.current.threadId === forThread && latestLoad.current.ticket === ticket
    void getChanges(forThread, signal).then((next) => {
      if (!isCurrent()) return
      setData(next)
      setError(null)
    }).catch((reason) => {
      if (!isCurrent()) return
      setData(null)
      setError(describe(reason))
    })
  }

  useEffect(() => {
    // A cleared selection is handled by the render-phase sync above, so there is
    // nothing to load here.
    if (!threadId || !panelVisible) return
    const controller = new AbortController()
    load(threadId, controller.signal)
    return () => controller.abort()
  }, [threadId, workbenchRevision, panelVisible])

  /**
   * One workspace read (view + Git projection). The previous read is aborted
   * and its ticket retired, so a slow older response can never paint over a
   * newer one even if the transport ignores the abort.
   */
  const loadWorkspace = (): void => {
    workspaceController.current?.abort()
    const controller = new AbortController()
    workspaceController.current = controller
    const ticket = latestWorkspace.current + 1
    latestWorkspace.current = ticket
    const isCurrent = (): boolean => !controller.signal.aborted && latestWorkspace.current === ticket
    void Promise.all([getWorkspaceView(controller.signal), getWorkspaceDiff(controller.signal)]).then(([view, diff]) => {
      if (!isCurrent()) return
      setWorkspaceView(view)
      setWorkspaceDiff(diff)
      setWorkspaceDraft((current) => current || view.active?.path || '')
      setWorkspaceError(null)
    }).catch((reason) => {
      if (!isCurrent()) return
      setWorkspaceError(describe(reason))
    })
  }

  useEffect(() => {
    const seen = workspaceSeen.current
    workspaceSeen.current = { threadId, revision: workbenchRevision }
    // A thread switch (or the first paint) must show this thread's workspace at
    // once; only revision bumps — a burst of tool calls — wait for the window.
    if (!panelVisible) return
    if (seen !== null && seen.threadId === threadId) {
      workspaceTimer.current = window.setTimeout(() => {
        workspaceTimer.current = null
        loadWorkspace()
      }, WORKSPACE_REFRESH_DEBOUNCE_MS)
    } else {
      loadWorkspace()
    }
    return () => {
      if (workspaceTimer.current !== null) {
        window.clearTimeout(workspaceTimer.current)
        workspaceTimer.current = null
      }
    }
  }, [threadId, workbenchRevision, panelVisible])

  // Unmount only: a pending read must not land on a dead panel, and a scheduled
  // reload must not fire after the panel is gone.
  useEffect(() => () => {
    workspaceController.current?.abort()
    if (workspaceTimer.current !== null) {
      window.clearTimeout(workspaceTimer.current)
      workspaceTimer.current = null
    }
  }, [])

  const refreshWorkspace = (): void => {
    loadWorkspace()
  }

  const changeWorkspace = async (): Promise<void> => {
    const path = workspaceDraft.trim()
    if (!path) return
    setSwitching(true)
    try {
      await switchWorkspace({ path })
      // Re-read through the guarded loader: the switch itself is a mutation,
      // only the newest read may paint the new root's projection.
      loadWorkspace()
    } catch (reason) {
      setWorkspaceError(describe(reason))
    } finally {
      setSwitching(false)
    }
  }

  if (!threadId) {
    return <EmptyState title={t('workbench.noThreadTitle')} hint={t('workbench.noThreadChangesHint')} />
  }
  if (error) return <p className="ark-panel__error">{error}</p>
  if (!data) return <p className="ark-panel__hint">{t('workbench.changes.loading')}</p>
  const gitSummary = workspaceDiff ? workspaceDiffSummary(workspaceDiff) : null
  return (
    <section className="ark-panel">
      <header className="ark-panel__head">
        <h2>{t('workbench.changes.title')}</h2>
        <span>{changesSummary(data.changes).map((part) => t(part.key, part.params)).join(' · ')}</span>
      </header>
      <p className="ark-panel__section">{t('workbench.changes.writesTitle')}</p>
      {data.changes.length === 0 ? (
        <EmptyState title={t('workbench.changes.emptyTitle')} hint={t('workbench.changes.emptyHint')} />
      ) : null}
      <p className="ark-panel__hint ark-panel__hint--flush">{t('workbench.changes.scopeHint')}</p>
      <div className="ark-workspace-switch">
        <button type="button" className="ark-workspace-switch__toggle" aria-expanded={workspaceOpen} onClick={() => setWorkspaceOpen(!workspaceOpen)}>
          <Icon name="chevron" size={12} className={workspaceOpen ? 'is-open' : ''} />
          {t('workbench.changes.workspaceToggle')}
        </button>
        {workspaceOpen ? (
        <>
        <label htmlFor="changes-workspace">{t('workbench.changes.workspaceLabel')}</label>
        <div className="ark-workspace-switch__controls">
          <input
            id="changes-workspace"
            value={workspaceDraft}
            spellCheck={false}
            autoComplete="off"
            placeholder={t('workbench.changes.workspacePlaceholder')}
            onChange={(event) => setWorkspaceDraft(event.target.value)}
          />
          <button type="button" className="ark-linkbtn" disabled={switching || !workspaceDraft.trim()} onClick={() => void changeWorkspace()}>
            {switching ? t('workbench.changes.switching') : t('workbench.changes.switch')}
          </button>
          <button type="button" className="ark-linkbtn" disabled={switching} onClick={refreshWorkspace}>
            {t('workbench.changes.refreshDiff')}
          </button>
        </div>
        {workspaceView?.active ? (
          <p className="ark-panel__hint ark-panel__hint--flush">
            {t('workbench.changes.activePath', { path: workspaceView.active.path })}
          </p>
        ) : null}
        <p className="ark-panel__hint ark-panel__hint--flush">{t('workbench.changes.switchBlocked')}</p>
        {workspaceError ? <p className="ark-panel__error">{workspaceError}</p> : null}
        </>
        ) : null}
      </div>
      {gitSummary ? (
        <div className="ark-workspace-diff">
          <p className="ark-panel__section">{t('workbench.changes.gitTitle')}</p>
          <p className="ark-workspace-diff__summary">
            {t(gitSummary.staged.key, gitSummary.staged.params)} · {t(gitSummary.unstaged.key, gitSummary.unstaged.params)} ·{' '}
            {t(gitSummary.untracked.key, gitSummary.untracked.params)}
          </p>
          {gitSummary.truncated ? (
            <p className="ark-panel__hint ark-panel__hint--flush">{t('workbench.changes.truncated')}</p>
          ) : null}
          {([
            [t('workbench.changes.staged'), workspaceDiff?.staged ?? []],
            [t('workbench.changes.unstaged'), workspaceDiff?.unstaged ?? []],
            [t('workbench.changes.untracked'), workspaceDiff?.untracked ?? []]
          ] as const)
            .filter(([, files]) => files.length > 0)
            .map(([label, files]) => (
              <section key={label} className="ark-workspace-diff__group">
                <h3>{label}</h3>
                {files.map((file) => (
                  <DiffFileDetails
                    key={`${file.status}:${file.path}`}
                    file={file}
                    noPatchLabel={t('workbench.changes.noPatch')}
                    truncatedLabel={t('workbench.changes.truncatedFile')}
                    binaryLabel={t('workbench.changes.binaryFile')}
                  />
                ))}
              </section>
            ))}
        </div>
      ) : null}
      {data.changes.length > 0 ? (
        <div className="ark-panel__list">
          {data.changes.map((change) => (
            <button className="ark-panel__row" type="button" key={change.path} onClick={() => selectFile(change.path)}>
              <code>{change.path}</code>
              <span>{change.operation} · seq {change.seq}</span>
              <Icon name="file" size={12} />
            </button>
          ))}
        </div>
      ) : null}
    </section>
  )
}

/**
 * One collapsible file row. The patch is parsed only while expanded: the panel
 * can list hundreds of changed files, and eagerly mounting every diff would
 * parse all of them on open.
 */
function DiffFileDetails(props: {
  file: WorkspaceDiffFile
  noPatchLabel: string
  truncatedLabel: string
  binaryLabel: string
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const { file, noPatchLabel, truncatedLabel, binaryLabel } = props
  return (
    <details
      className="ark-workspace-diff__file"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        <code>
          {file.status} {file.path}
          {file.truncated ? truncatedLabel : ''}
          {file.binary ? binaryLabel : ''}
        </code>
      </summary>
      {open ? (
        file.patch ? (
          <DiffView patch={file.patch} />
        ) : (
          <p className="ark-panel__hint ark-panel__hint--flush">{noPatchLabel}</p>
        )
      ) : null}
    </details>
  )
}
