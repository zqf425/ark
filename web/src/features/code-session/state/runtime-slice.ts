import type { StateCreator } from 'zustand'
import { loadPersistedDrafts, persistDrafts } from './draft-storage'

declare const queuedMessageBrand: unique symbol
export type QueuedMessageId = string & { readonly [queuedMessageBrand]: true }
export type QueuedMessage = { id: QueuedMessageId; text: string }

/**
 * Store key holding the new-task page's unsent draft. It rides the same
 * `drafts` map (and its localStorage mirror) as per-thread drafts; the id
 * namespace is UUIDs, so this reserved key can never collide with a thread.
 */
export const NEW_TASK_DRAFT_KEY = 'new-task'

/** Composer error banner key: the live thread, or the new-task reserved key. */
export function commandErrorKey(threadId: string | null): string {
  return threadId ?? NEW_TASK_DRAFT_KEY
}

let fallbackQueueId = 0
function nextQueuedMessageId(): QueuedMessageId {
  const id = globalThis.crypto?.randomUUID?.() ??
    `queued-${Date.now().toString(36)}-${(++fallbackQueueId).toString(36)}`
  return id as QueuedMessageId
}

export type RuntimeSlice = {
  online: 'unknown' | 'online' | 'offline'
  healthVersion: string | null
  runtimeVersion: string | null
  dataDir: string | null
  threadCount: number | null
  checkedAt: number | null
  healthError: string | null
  interrupting: boolean
  /** Per-thread send gate so one composer cannot block another thread. */
  sendingByThread: Record<string, boolean>
  commandErrorByThread: Record<string, string | null>
  /** Unsent composer drafts keyed by thread id (survive thread switches). */
  drafts: Record<string, string>
  /** ID-based delivery queues keyed by thread id; UI state, never wire state. */
  queuedMessages: Record<string, QueuedMessage[]>
  /** Restore the persisted draft mirror into the store (once at mount). */
  hydrateDrafts: () => void
  setHealth: (payload: { online: boolean; version?: string | null; error?: string | null }) => void
  setRuntimeInfo: (payload: { version: string | null; dataDir: string | null; threadCount: number | null }) => void
  setThreadSending: (threadId: string, sending: boolean) => void
  setInterrupting: (interrupting: boolean) => void
  setThreadCommandError: (threadId: string, message: string | null) => void
  setDraft: (threadId: string, text: string) => void
  clearDraft: (threadId: string) => void
  queueMessage: (threadId: string, text: string) => void
  removeQueuedMessage: (threadId: string, id: QueuedMessageId) => void
  /** Remove the accepted head only if it is still the message being drained. */
  dequeueMessage: (threadId: string, id: QueuedMessageId) => void
}

export const createRuntimeSlice: StateCreator<RuntimeSlice, [], [], RuntimeSlice> = (set, get) => ({
  online: 'unknown',
  healthVersion: null,
  runtimeVersion: null,
  dataDir: null,
  threadCount: null,
  checkedAt: null,
  healthError: null,
  interrupting: false,
  sendingByThread: {},
  commandErrorByThread: {},
  drafts: {},
  queuedMessages: {},

  // The renderer reloads outside the app's control (arkd restart tears the
  // window's connections and the desktop shell reloads, a dev HMR swap does
  // the same, a renderer crash too). To the user that reads as "a session
  // finished and every other composer went empty", so drafts are hydrated
  // from localStorage once at mount and mirrored back on every change.
  hydrateDrafts: () => set({ drafts: loadPersistedDrafts() }),

  setHealth: ({ online, version = null, error = null }) =>
    set({
      online: online ? 'online' : 'offline',
      healthVersion: version ?? null,
      healthError: error,
      checkedAt: Date.now()
    }),

  setRuntimeInfo: ({ version, dataDir, threadCount }) =>
    set({ runtimeVersion: version, dataDir, threadCount }),

  setThreadSending: (threadId, sending) =>
    set((state) => ({
      sendingByThread: { ...state.sendingByThread, [threadId]: sending }
    })),
  setInterrupting: (interrupting) => set({ interrupting }),
  setThreadCommandError: (threadId, message) =>
    set({
      commandErrorByThread: { ...get().commandErrorByThread, [threadId]: message }
    }),

  // One entry per thread; empty text stores "" so a cleared draft does not
  // resurrect the old content, and the map is pruned when a thread's draft is
  // sent so long sessions do not accumulate stale entries. Every change is
  // mirrored to localStorage so a reload (shell restart, arkd bounce, crash)
  // restores each thread's unsent text instead of dropping it. The mirror write
  // is scheduled outside the state updater and lands on a trailing window:
  // serializing the whole map per keystroke is what made typing stutter.
  setDraft: (threadId, text) => {
    const drafts = { ...get().drafts, [threadId]: text }
    set({ drafts })
    persistDrafts(drafts)
  },
  clearDraft: (threadId) => {
    const current = get().drafts
    if (!(threadId in current)) return
    const next = { ...current }
    delete next[threadId]
    set({ drafts: next })
    persistDrafts(next)
  },

  queueMessage: (threadId, text) =>
    set((state) => ({
      queuedMessages: {
        ...state.queuedMessages,
        [threadId]: [...(state.queuedMessages[threadId] ?? []), { id: nextQueuedMessageId(), text }]
      }
    })),
  removeQueuedMessage: (threadId, id) =>
    set((state) => {
      const queue = state.queuedMessages[threadId]
      const index = queue?.findIndex((message) => message.id === id) ?? -1
      if (!queue || index < 0) return state
      const next = queue.filter((message) => message.id !== id)
      const queuedMessages = { ...state.queuedMessages }
      if (next.length > 0) queuedMessages[threadId] = next
      else delete queuedMessages[threadId]
      return { queuedMessages }
    }),
  dequeueMessage: (threadId, id) =>
    set((state) => {
      const queue = state.queuedMessages[threadId]
      if (!queue?.length || queue[0]?.id !== id) return state
      const next = queue.slice(1)
      const queuedMessages = { ...state.queuedMessages }
      if (next.length > 0) queuedMessages[threadId] = next
      else delete queuedMessages[threadId]
      return { queuedMessages }
    })
})
