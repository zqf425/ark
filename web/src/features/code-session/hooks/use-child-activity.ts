/**
 * The thread's child-run list, shared by the in-canvas background banner and
 * the composer hint (Qoder-referenced session layout).
 *
 * Module-level cache keyed by thread id + `childRunRevision`, the same shape
 * as `use-thread-skills.ts`: concurrent mounts share one request, and the
 * list is re-read only when `child_activity`/`child_completed` bumps the
 * revision — never per streamed token. A failed fetch is not cached as fresh
 * data; the previous snapshot (if any) keeps rendering until a read lands, and
 * the failure is remembered so the next mount retries instead of rendering a
 * stale "running" row forever.
 */
import { useEffect, useState } from 'react'
import type { ChildRunSummary } from '../../../shared/contracts'
import { listChildRuns } from '../api/child-runs-api'
import { useCodeSessionStore } from '../state/store'

type CacheEntry = {
  revision: number
  runs: ChildRunSummary[] | null
  promise?: Promise<void>
  /** Set by a failed read so the next mount retries this revision's list. */
  failed?: boolean
}

const cache = new Map<string, CacheEntry>()

/** Runs that still hold (or wait for) a concurrency slot. */
export function isActiveChildRun(run: ChildRunSummary): boolean {
  return run.status === 'running' || run.status === 'queued'
}

export function useChildActivity(threadId: string | null): ChildRunSummary[] | null {
  const revision = useCodeSessionStore((s) => s.childRunRevision)
  const [, setTick] = useState(0)

  useEffect(() => {
    if (!threadId) return undefined
    const existing = cache.get(threadId)
    // A failed read leaves the last snapshot on screen but must not be treated
    // as this revision's answer: remounting (thread switch) retries it.
    const served = existing && existing.revision === revision && existing.runs && !existing.promise
    if (served && !existing?.failed) return undefined
    const entry: CacheEntry =
      existing && existing.revision === revision ? existing : { revision, runs: existing?.runs ?? null }
    if (!entry.promise) {
      entry.failed = false
      entry.promise = listChildRuns(threadId)
        .then((response) => {
          entry.runs = response.child_runs
        })
        .catch(() => {
          // Keep the previous snapshot rendering, but remember that this
          // revision's list was never actually read.
          entry.failed = true
        })
        .finally(() => {
          entry.promise = undefined
          // A newer revision may have replaced the entry while this read was
          // in flight; the stale response must not clobber it.
          if (cache.get(threadId) === entry || !cache.has(threadId)) cache.set(threadId, entry)
          setTick((tick) => tick + 1)
        })
      cache.set(threadId, entry)
    }
    void entry.promise.then(() => setTick((tick) => tick + 1))
    return undefined
  }, [threadId, revision])

  const entry = threadId ? cache.get(threadId) : undefined
  return entry?.runs ?? null
}