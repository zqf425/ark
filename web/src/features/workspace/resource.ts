import { useEffect } from 'react'
import { create } from 'zustand'
import type { WorkspaceDiff, WorkspaceView } from '../../shared/contracts'
import { describeError } from '../../shared/api/error-describe'
import { translateNow } from '../../shared/i18n/current'
import { getWorkspaceDiff, getWorkspaceView, switchWorkspace } from './api/workspace-api'

type Snapshot = {
  view: WorkspaceView | null
  diff: WorkspaceDiff | null
  loading: boolean
  error: string | null
}

const useSnapshot = create<Snapshot>()(() => ({ view: null, diff: null, loading: false, error: null }))

// All observers share this read. A successful switch or explicit refresh
// retires the entire generation even when the transport ignores abort.
let controller = new AbortController()
let viewRead: Promise<WorkspaceView> | undefined
let pairRead: Promise<void> | undefined

function retireReads(): void {
  controller.abort()
  controller = new AbortController()
  viewRead = undefined
  pairRead = undefined
}

function publishView(view: WorkspaceView): void {
  useSnapshot.setState(({ diff }) => ({
    view, diff: diff?.generation === view.generation ? diff : null
  }))
}

/** Recheck the root and recents without requesting a whole Git diff. */
export function refreshWorkspaceView(): Promise<WorkspaceView> {
  if (viewRead) return viewRead
  const { signal } = controller
  viewRead = getWorkspaceView(signal).then((view) => {
    if (!signal.aborted) publishView(view)
    return view
  }).finally(() => {
    if (!signal.aborted) viewRead = undefined
  })
  return viewRead
}

async function loadPair(signal: AbortSignal, confirmed?: WorkspaceView): Promise<void> {
  // A host switch can happen between the two server reads. Retry once,
  // never display one root's patch under another root's name.
  for (let attempt = 0; attempt < 2; attempt++) {
    const [view, diff] = await Promise.all([
      confirmed ?? refreshWorkspaceView(), getWorkspaceDiff(signal)
    ])
    if (signal.aborted) return
    if (view.generation === diff.generation && useSnapshot.getState().view?.generation === view.generation) {
      useSnapshot.setState({ diff, loading: false, error: null })
      return
    }
    confirmed = undefined
  }
  throw new Error(translateNow('workbench.changes.outdated'))
}

function readPair(confirmed?: WorkspaceView): Promise<void> {
  if (pairRead) return pairRead
  const { signal } = controller
  useSnapshot.setState({ loading: true })
  pairRead = loadPair(signal, confirmed).catch((reason) => {
    if (!signal.aborted) useSnapshot.setState({ loading: false, error: describeError(reason, translateNow) })
  }).finally(() => {
    if (!signal.aborted) pairRead = undefined
  })
  return pairRead
}

/** Join an outstanding read unless a manual or revision-driven refresh supersedes it. */
export function refreshWorkspace(force = false): Promise<void> {
  if (force) retireReads()
  return readPair()
}

/** Only a host-confirmed switch changes the shared active root. */
export async function changeWorkspace(path: string): Promise<void> {
  const view = await switchWorkspace({ path })
  retireReads()
  publishView(view)
  await readPair(view)
}

/** Read-only view shared by the rail and the session workspace picker. */
export function useWorkspaceView(): WorkspaceView | null {
  const view = useSnapshot((s) => s.view)
  useEffect(() => {
    if (!useSnapshot.getState().view) void refreshWorkspaceView().catch(() => {})
  }, [])
  return view
}

/** Subscribe without initiating I/O. The caller owns its visibility and refresh schedule. */
export function useWorkspaceSnapshot(): Snapshot {
  return useSnapshot()
}
