import type { StateCreator } from 'zustand'
import type { RuntimeEvent, ThreadId, ThreadItem, ThreadRuntimeSnapshot, ThreadUsageResponse } from '../../../shared/contracts'
import type { StreamStatus } from '../api/events-api'
import { applyEvent, emptyItemsState, markApprovalLocally, markUserInputLocally, seedFromItems } from './items-reducer'
import { cancelUsageRequest, createUsageRequest, seedUsage } from './usage'
import { indexRounds, roundsFromTurnUsage } from './rounds'
import type { ItemsSnapshot, LoadStatus, UsageRequest } from './types'

export type ItemsSlice = ItemsSnapshot & {
  /** A new identity per detail seed, even when revisiting the same thread. */
  detailOwner: { threadId: ThreadId } | null
  detailStatus: LoadStatus
  detailError: string | null
  streamStatus: StreamStatus
  streamError: string | null
  /**
   * Bumped to force the stream hook to re-fetch the detail and re-subscribe SSE
   * from the new watermark (e.g. after rewind physically truncates history).
   */
  reloadToken: number
  requestStreamReload: () => void
  /** Replace the stream with the authoritative server snapshot. */
  seedItems: (threadId: ThreadId, items: ThreadItem[], lastSeq: number, runtime: ThreadRuntimeSnapshot, snapshotAt?: number) => void
  /** Fold one SSE event through the pure reducer. */
  ingestEvent: (event: RuntimeEvent) => void
  resetItems: () => void
  setDetailStatus: (status: LoadStatus, error?: string | null) => void
  setStreamStatus: (status: StreamStatus, error?: string | null) => void
  noteApprovalResolved: (approvalId: string, approved: boolean) => void
  noteUserInputAnswered: (requestId: string, answer: string) => void
  /** Claim the thread's usage snapshot and return its seq/generation ticket. */
  beginThreadUsage: (threadId: string) => UsageRequest
  /** Apply a response only when its ticket still owns this thread projection. */
  noteThreadUsage: (usage: ThreadUsageResponse, request: UsageRequest) => boolean
  /** Release a failed or aborted owner without clearing a newer request. */
  cancelThreadUsage: (request: UsageRequest) => void
  /** Merge per-turn timings monotonically with newer reducer-banked rows. */
  noteThreadRounds: (response: ThreadUsageResponse) => void
}

export const createItemsSlice: StateCreator<ItemsSlice, [], [], ItemsSlice> = (set, get) => ({
  ...emptyItemsState(),
  detailOwner: null,
  detailStatus: 'idle',
  detailError: null,
  streamStatus: 'closed',
  streamError: null,
  reloadToken: 0,

  requestStreamReload: () => set((state) => ({ reloadToken: state.reloadToken + 1 })),

  seedItems: (threadId, items, lastSeq, runtime, snapshotAt) => set((state) => ({
    ...seedFromItems(items, lastSeq, runtime, snapshotAt, state),
    // A fresh server snapshot invalidates every workbench projection, even
    // when the thread id did not change (reload after rewind, another client).
    workbenchRevision: state.workbenchRevision + 1,
    // The detail load is also the authoritative moment to re-read child runs:
    // a background sub-agent that settled while this thread was off screen has
    // no event above the new watermark, so only this bump can retire the cached
    // "running" row the banner renders with a live clock.
    childRunRevision: state.childRunRevision + 1,
    detailOwner: { threadId },
    detailStatus: 'ready',
    detailError: null
  })),

  ingestEvent: (event) => set(applyEvent(get(), event)),

  resetItems: () => set((state) => ({
    ...emptyItemsState(),
    workbenchRevision: state.workbenchRevision + 1,
    // Monotonic like `workbenchRevision` (design web.md): a counter that fell
    // back to 0 made the per-thread child-run cache look fresh — same revision,
    // older list — so switching back to a thread never re-read its children and
    // left the banner spinning on a finished run.
    childRunRevision: state.childRunRevision + 1,
    detailOwner: null,
    detailStatus: 'idle',
    detailError: null,
    streamStatus: 'closed',
    streamError: null
  })),

  setDetailStatus: (status, error = null) => set({ detailStatus: status, detailError: error }),

  setStreamStatus: (status, error) => set((state) => ({
    streamStatus: status,
    // `onStatus('reconnecting')` follows `onError` in the SSE loop. A bare
    // status update must not erase the transport diagnostic; only an explicit
    // argument or a recovered `open` changes it.
    streamError: error !== undefined ? error : status === 'open' ? null : state.streamError
  })),

  noteApprovalResolved: (approvalId, approved) => set(markApprovalLocally(get(), approvalId, approved)),

  noteUserInputAnswered: (requestId, answer) => set(markUserInputLocally(get(), requestId, answer)),

  beginThreadUsage: (threadId) => {
    const request = createUsageRequest(get(), threadId)
    set({ usageRequest: request, usageTail: null })
    return request
  },

  noteThreadUsage: (usage, request) => {
    let accepted = false
    set((state) => {
      const next = seedUsage(state, usage, request)
      accepted = next !== state
      return next
    })
    return accepted
  },

  cancelThreadUsage: (request) => set((state) => cancelUsageRequest(state, request)),

  noteThreadRounds: (response) => set((state) => {
    const rounds = roundsFromTurnUsage(response, state.rounds)
    return { rounds, roundIndex: indexRounds(rounds) }
  })
})
