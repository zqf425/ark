/**
 * Store composition root for the Code screen.
 *
 * Threads, streamed items and runtime commands share one store. The shell
 * owns layout, so resizing never invalidates conversation selectors.
 */
import { create } from 'zustand'
import { createItemsSlice, type ItemsSlice } from './items-slice'
import { createRuntimeSlice, type RuntimeSlice } from './runtime-slice'
import { createThreadsSlice, type ThreadsSlice } from './threads-slice'

export type CodeSessionStore = ThreadsSlice & ItemsSlice & RuntimeSlice

export const useCodeSessionStore = create<CodeSessionStore>()((...args) => ({
  ...createThreadsSlice(...args),
  ...createItemsSlice(...args),
  ...createRuntimeSlice(...args)
}))

export type { ItemsSlice, RuntimeSlice, ThreadsSlice }
