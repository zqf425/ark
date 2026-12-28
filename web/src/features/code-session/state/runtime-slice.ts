import type { StateCreator, StoreApi } from 'zustand'
import type { ThreadRuntimeSettings, TurnRequest } from '../../../shared/contracts'
import type { AttachmentPreview } from '../components/attachment-preview-model'
import { loadFirstTarget, loadPersistedDrafts, persistDrafts, rememberFirstTarget, type FirstTarget } from './draft-storage'

declare const queuedMessageBrand: unique symbol
export type QueuedMessageId = string & { readonly [queuedMessageBrand]: true }
export type QueueDelivery =
  | { state: 'sending' }
  | { state: 'waiting'; attempt: number; retryAt: number }
  | { state: 'paused' | 'uncertain' }
export type QueuedMessage = { id: QueuedMessageId; text: string; delivery?: QueueDelivery }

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

/** Generate a turn receipt key, including on LAN origins without randomUUID. */
export function nextTurnRequestId(): string {
  if (globalThis.crypto.randomUUID) return globalThis.crypto.randomUUID()
  // Non-secure LAN origins can expose getRandomValues but not randomUUID.
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6]! & 0x0f) | 0x40
  bytes[8] = (bytes[8]! & 0x3f) | 0x80
  return Array.from(bytes, (value, i) =>
    ([4, 6, 8, 10].includes(i) ? '-' : '') + value.toString(16).padStart(2, '0')
  ).join('')
}

/** Only a live ordinary start has the original TurnRequest available for a confirmed retry. */
export type PendingFirstTurn = FirstTarget & {
  request: TurnRequest | null
  runtime: ThreadRuntimeSettings
  status: 'unknown' | 'empty' | 'active' | 'recorded'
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
  /** Keep uploaded references across thread switches without persisting them. */
  attachmentDrafts: Record<string, AttachmentPreview[]>
  updateAttachmentDraft: (threadId: string, update: (current: AttachmentPreview[]) => AttachmentPreview[]) => void
  /** ID-based delivery queues keyed by thread id; UI state, never wire state. */
  queuedMessages: Record<string, QueuedMessage[]>
  pendingFirstTurn: PendingFirstTurn | null
  setPendingFirstTurn: (pending: PendingFirstTurn | null) => void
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
  updateQueueHead: (threadId: string, expected: QueuedMessage, delivery?: QueueDelivery) => QueuedMessage | undefined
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
  attachmentDrafts: {},
  queuedMessages: {},
  pendingFirstTurn: null,
  setPendingFirstTurn: (pendingFirstTurn) => {
    rememberFirstTarget(pendingFirstTurn)
    set({ pendingFirstTurn })
  },

  // The renderer reloads outside the app's control (arkd restart tears the
  // window's connections and the desktop shell reloads, a dev HMR swap does
  // the same, a renderer crash too). To the user that reads as "a session
  // finished and every other composer went empty", so drafts are hydrated
  // from localStorage once at mount and mirrored back on every change.
  hydrateDrafts: () => {
    const target = loadFirstTarget()
    set({
      drafts: loadPersistedDrafts(),
      pendingFirstTurn: target ? { ...target, request: null, runtime: {}, status: 'unknown' } : null
    })
  },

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

  ...createDeliveryActions(set, get)
})

type DeliveryActions = Pick<RuntimeSlice,
  'updateAttachmentDraft' | 'queueMessage' | 'updateQueueHead' | 'removeQueuedMessage' | 'dequeueMessage'>

const createDeliveryActions = (
  set: StoreApi<RuntimeSlice>['setState'],
  get: StoreApi<RuntimeSlice>['getState']
): DeliveryActions => ({
  updateAttachmentDraft: (threadId, update) => set((state) => {
    const attachmentDrafts = { ...state.attachmentDrafts }
    const updated = update(attachmentDrafts[threadId] ?? [])
    if (updated.length) attachmentDrafts[threadId] = updated
    else delete attachmentDrafts[threadId]
    return { attachmentDrafts }
  }),

  queueMessage: (threadId, text) =>
    set((state) => ({
      queuedMessages: {
        ...state.queuedMessages,
        [threadId]: [...(state.queuedMessages[threadId] ?? []), { id: nextTurnRequestId() as QueuedMessageId, text }]
      }
    })),
  // The queue item, rather than the mounted composer, owns the in-flight
  // lease. A late callback can only replace the exact snapshot it claimed.
  updateQueueHead: (threadId, expected, delivery) => {
    const queues = get().queuedMessages
    const queue = queues[threadId]
    if (queue?.[0] !== expected) return
    const updated = { ...expected, delivery }
    set({ queuedMessages: { ...queues, [threadId]: [updated, ...queue.slice(1)] } })
    return updated
  },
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
