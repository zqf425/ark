/** One per-thread child list shared by the banner, composer hint and inspector. */
import { useCallback, useSyncExternalStore } from 'react'
import type { ChildRunListResponse, ChildRunSummary } from '../../../shared/contracts'
import { listChildRuns } from '../api/child-runs-api'
import { useCodeSessionStore, type ItemsSlice } from '../state/store'

type Snapshot = {
  data: ChildRunListResponse | null
  /** Only a successful read for this visit can supply actionable panel rows. */
  owner: ItemsSlice['detailOwner']
}

type CacheEntry = {
  snapshot: Snapshot
  /** A pending or successful read owns this revision. Failures release it for retry. */
  revision: number | null
  controller?: AbortController
  listeners: Set<() => void>
}

const cache = new Map<string, CacheEntry>()

function readyDetail(state: ItemsSlice, threadId: string | null): ItemsSlice['detailOwner'] {
  return state.detailStatus === 'ready' && state.detailOwner?.threadId === threadId ? state.detailOwner : null
}

async function load(
  threadId: string,
  revision: number,
  entry: CacheEntry,
  onError?: (error: unknown) => void
): Promise<void> {
  entry.controller?.abort()
  const controller = new AbortController()
  entry.controller = controller
  entry.revision = revision
  const current = (): boolean => {
    const state = useCodeSessionStore.getState()
    return !controller.signal.aborted && state.childRunRevision === revision && !!readyDetail(state, threadId)
  }

  // StrictMode can release and immediately reacquire the same subscription.
  await Promise.resolve()
  if (!current()) return
  try {
    const data = await listChildRuns(threadId, controller.signal)
    if (!current()) return
    entry.snapshot = { data, owner: useCodeSessionStore.getState().detailOwner }
  } catch (error) {
    if (!current()) return
    entry.revision = null
    entry.snapshot = { data: entry.snapshot.data, owner: null }
    onError?.(error)
  }
  entry.controller = undefined
  for (const notify of entry.listeners) notify()
}

function subscribe(threadId: string, revision: number, notify: () => void): () => void {
  let entry = cache.get(threadId)
  if (!entry) {
    entry = { snapshot: { data: null, owner: null }, revision: null, listeners: new Set() }
    cache.set(threadId, entry)
  }
  entry.listeners.add(notify)
  if (entry.revision !== revision) void load(threadId, revision, entry)
  return () => {
    entry.listeners.delete(notify)
    if (!entry.listeners.size && entry.controller) {
      entry.controller.abort()
      entry.controller = undefined
      entry.revision = null
    }
  }
}

/** Subscribe to a ready thread's list and allow a post-action refresh for all readers. */
export function useChildRunList(threadId: string | null): {
  data: ChildRunListResponse | null
  lastGood: ChildRunSummary[] | null
  refresh: (onError: (error: unknown) => void) => void
} {
  const owner = useCodeSessionStore((state) => readyDetail(state, threadId))
  const revision = useCodeSessionStore((state) => state.childRunRevision)
  const listen = useCallback((notify: () => void) => {
    if (!owner || !threadId) return () => {}
    return subscribe(threadId, revision, notify)
  }, [threadId, revision, owner])
  const snapshot = useSyncExternalStore(listen, () =>
    owner && threadId ? cache.get(threadId)?.snapshot ?? null : null
  )
  const refresh = (onError: (error: unknown) => void): void => {
    if (!threadId || !owner) return
    const entry = cache.get(threadId)
    const state = useCodeSessionStore.getState()
    if (entry?.listeners.size && owner === readyDetail(state, threadId)) {
      void load(threadId, state.childRunRevision, entry, onError)
    }
  }
  const data = snapshot?.owner === owner ? snapshot.data : null
  return { data, lastGood: snapshot?.data?.child_runs ?? null, refresh }
}

/** Runs that still hold (or wait for) a concurrency slot. */
export function isActiveChildRun(run: ChildRunSummary): boolean {
  return run.status === 'running' || run.status === 'queued'
}

/** The read-only activity surfaces retain their last good list on failure. */
export function useChildActivity(threadId: string | null): ChildRunSummary[] | null {
  return useChildRunList(threadId).lastGood
}
