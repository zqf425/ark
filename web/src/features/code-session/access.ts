/** Narrow subscriptions for scenes outside Code. The store and mutable snapshots stay private. */
import type { ThreadId } from '../../shared/contracts'
import { NEW_TASK_DRAFT_KEY } from './state/runtime-slice'
import { useCodeSessionStore } from './state/store'

export const useActiveThreadId = () => useCodeSessionStore((s) => s.activeThreadId)
export const useSessionThreads = () => useCodeSessionStore((s) => s.threads)
export const useWorkbenchRevision = () => useCodeSessionStore((s) => s.workbenchRevision)
export const useActiveChildCount = () => useCodeSessionStore((s) => s.childRunActiveCount)
export const useRuntimeVersion = () => useCodeSessionStore((s) => s.runtimeVersion ?? s.healthVersion)
export const useTurnBusy = () => useCodeSessionStore((s) => Boolean(s.activeTurnId) || s.streamStatus !== 'open')
export const usePendingFirstTurn = () => useCodeSessionStore((s) => s.pendingFirstTurn)
export const useFirstTurnBusy = () => useCodeSessionStore((s) => !!s.sendingByThread[NEW_TASK_DRAFT_KEY])

/** Select a thread by id without changing the shell scene. */
export function selectThread(threadId: ThreadId): void {
  useCodeSessionStore.getState().setActiveThread(threadId)
}

/** Restore the draft mirror at application startup. */
export function hydrateDrafts(): void {
  useCodeSessionStore.getState().hydrateDrafts()
}

/** A failed preparation has no recovery record. A dispatched start does. */
export function hasPendingFirstTurn(): boolean {
  return useCodeSessionStore.getState().pendingFirstTurn !== null
}

/** Stop tracking an uncertain start while preserving its thread and editor draft. */
export function detachFirstTurn(): void {
  useCodeSessionStore.getState().setPendingFirstTurn(null)
}
