import { create, type StateCreator } from 'zustand'

/** Right-hand panel slots the Code page exposes (design §7.10.2 workbench). */
export type PanelId = 'changes' | 'plan' | 'file' | 'terminal' | 'subagents'

/** Purely presentational layout state; no business semantics. */
export type WorkbenchSlice = {
  activePanel: PanelId
  leftWidth: number
  leftCollapsed: boolean
  rightWidth: number
  rightCollapsed: boolean
  selectedFilePath: string | null
  setActivePanel: (panel: PanelId) => void
  /** Explicit "open this context view" intent: selects the tab AND expands. */
  openPanel: (panel: PanelId) => void
  setLeftWidth: (width: number) => void
  toggleLeft: () => void
  setRightWidth: (width: number) => void
  toggleRight: () => void
  selectFile: (path: string | null) => void
}

const MIN_SIDE = 200
const MAX_SIDE = 640

/**
 * The design's workbench narrows its side columns below 1560px (286 / 372)
 * and drops the thread column to 280px once the inspector is hidden at
 * 1380px. Widths stay user-resizable after the first load.
 */
const initialViewport = typeof window === 'undefined' ? 1440 : window.innerWidth
const DEFAULT_LEFT = initialViewport > 1560 ? 306 : initialViewport > 1380 ? 286 : 280
const DEFAULT_RIGHT = initialViewport > 1560 ? 400 : 372

export function clampSideWidth(width: number): number {
  if (!Number.isFinite(width)) return DEFAULT_LEFT
  return Math.min(MAX_SIDE, Math.max(MIN_SIDE, Math.round(width)))
}

export const createWorkbenchSlice: StateCreator<WorkbenchSlice, [], [], WorkbenchSlice> = (set) => ({
  activePanel: 'changes',
  leftWidth: DEFAULT_LEFT,
  leftCollapsed: false,
  rightWidth: DEFAULT_RIGHT,
  // The inspector starts closed: it is an on-demand context column, so the
  // conversation gets the full canvas until the user asks for the panels.
  rightCollapsed: true,
  selectedFilePath: null,

  // Selecting a tab is a layout change *inside* the inspector. It must never
  // reopen a drawer the user closed — only `openPanel`/`toggleRight` do that.
  setActivePanel: (panel) => set({ activePanel: panel }),
  openPanel: (panel) => set({ activePanel: panel, rightCollapsed: false }),
  setLeftWidth: (width) => set({ leftWidth: clampSideWidth(width) }),
  toggleLeft: () => set((state) => ({ leftCollapsed: !state.leftCollapsed })),
  setRightWidth: (width) => set({ rightWidth: clampSideWidth(width) }),
  toggleRight: () => set((state) => ({ rightCollapsed: !state.rightCollapsed })),
  // Picking a file is an explicit "open this file" intent, from the Changes
  // diff rows and the tool-card file chip alike: switch to the File panel AND
  // expand the inspector. Only `openPanel` (an explicit tab click) keeps a
  // closed inspector closed — a chip click while collapsed used to update
  // invisible state and read as a dead button (requirements/tool-file-preview.md).
  selectFile: (path) =>
    set(path ? { selectedFilePath: path, activePanel: 'file', rightCollapsed: false } : { selectedFilePath: null })
})

/** Layout belongs to the shell and survives a change of scene or thread. */
export const useLayoutStore = create<WorkbenchSlice>()(createWorkbenchSlice)
