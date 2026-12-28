/**
 * localStorage persistence for per-thread composer drafts (web-only, no wire).
 *
 * The in-memory store keeps drafts across thread switches, but the renderer
 * itself reloads far more often than users expect: an arkd restart tears the
 * page's SSE connections down and the desktop shell reloads the window, a
 * renderer crash or a dev-server HMR swap does the same. Whatever the trigger,
 * the user perceives "a session finished and every other composer went empty",
 * so the drafts must outlive the page, not only the React tree.
 *
 * Kept deliberately tiny and failure-tolerant: storage may be unavailable
 * (private mode, disabled), quota errors are swallowed, and every read is
 * schema-checked. The store remains the single live truth; this module is the
 * write-through mirror used only on hydration and unload-adjacent flushes.
 */

const STORAGE_KEY = 'ark.composer.drafts'
const FIRST_TARGET_KEY = 'ark.composer.first-target'
const THREAD_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
export type FirstTarget = { threadId: string; goal: boolean }

/** Persist only the tab's recovery target. Never serialize the request, attachment IDs or settings. */
export function rememberFirstTarget(target: FirstTarget | null): void {
  try {
    if (!target) window.sessionStorage.removeItem(FIRST_TARGET_KEY)
    else {
      const { threadId, goal } = target
      window.sessionStorage.setItem(FIRST_TARGET_KEY, JSON.stringify({ threadId, goal }))
    }
  } catch {
    // The live store still guards retries when tab storage is disabled.
  }
}

/** Reload restores a read-only pointer, never permission to submit another request. */
export function loadFirstTarget(): FirstTarget | null {
  try {
    const raw = window.sessionStorage.getItem(FIRST_TARGET_KEY)
    if (!raw) return null
    const { threadId, goal } = JSON.parse(raw)
    if (typeof threadId === 'string' && THREAD_ID.test(threadId) && typeof goal === 'boolean') {
      return { threadId, goal }
    }
  } catch {
    // Corruption or denied tab storage must not block loading the draft mirror.
  }
  return null
}
/** Bounded like every other client-side bookkeeping map (docs/modules/web.md). */
const MAX_DRAFTS = 100
/** One stored entry may not exceed this many characters. */
const MAX_DRAFT_CHARS = 100_000
/**
 * A draft changes on every keystroke and the mirror serializes the whole map,
 * so writes land on a trailing window instead of per call. `pagehide` /
 * `beforeunload` flush the pending map, so a reload still restores the last
 * keystrokes.
 */
const FLUSH_DELAY_MS = 300

type DraftMap = Record<string, string>

/** Availability is probed once: the probe itself is two synchronous writes. */
let storageState: 'unknown' | 'usable' | 'unusable' = 'unknown'

function isDraftMap(value: unknown): value is DraftMap {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  return Object.values(value).every((entry) => typeof entry === 'string')
}

function safeStorage(): Storage | null {
  if (storageState === 'unusable') return null
  try {
    const storage = window.localStorage
    if (storageState === 'unknown') {
      // Safari throws or returns null on access in private mode; probe it.
      const probe = '__ark_drafts_probe__'
      storage.setItem(probe, '1')
      storage.removeItem(probe)
      storageState = 'usable'
    }
    return storage
  } catch {
    storageState = 'unusable'
    return null
  }
}

function prune(map: DraftMap): DraftMap {
  const entries = Object.entries(map)
  if (entries.length <= MAX_DRAFTS) return map
  // Drop the oldest half deterministically: insertion order of object keys
  // matches first-write order, so the head of the list is the stalest. Empty
  // strings are tombstones (a cleared draft must not resurrect) and take part
  // in the bound like any other entry.
  return Object.fromEntries(entries.slice(entries.length - MAX_DRAFTS))
}

/** Load the persisted drafts; a missing or damaged payload reads as empty. */
export function loadPersistedDrafts(): DraftMap {
  // A read must never observe a mirror that still owes a write.
  flushPersistedDrafts()
  const storage = safeStorage()
  if (!storage) return {}
  try {
    const raw = storage.getItem(STORAGE_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (!isDraftMap(parsed)) return {}
    const bounded: DraftMap = {}
    for (const [threadId, text] of Object.entries(parsed)) {
      if (!threadId) continue
      bounded[threadId] = text.slice(0, MAX_DRAFT_CHARS)
    }
    return prune(bounded)
  } catch {
    return {}
  }
}

let pendingDrafts: DraftMap | null = null
let flushTimer: ReturnType<typeof setTimeout> | null = null

function writeDrafts(drafts: DraftMap): void {
  const storage = safeStorage()
  if (!storage) return
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify(prune(drafts)))
  } catch {
    // Quota or serialization failure: the in-memory store stays authoritative,
    // a lost mirror only costs a draft across the next reload.
  }
}

/** Write a pending mirror right now; a no-op when nothing is scheduled. */
export function flushPersistedDrafts(): void {
  if (flushTimer !== null) {
    clearTimeout(flushTimer)
    flushTimer = null
  }
  const drafts = pendingDrafts
  pendingDrafts = null
  if (drafts) writeDrafts(drafts)
}

/**
 * Replace the persisted mirror with `drafts` on a trailing window, so a burst
 * of keystrokes costs one serialization instead of one per character.
 * Failures are swallowed.
 */
export function persistDrafts(drafts: DraftMap): void {
  pendingDrafts = drafts
  if (flushTimer !== null) clearTimeout(flushTimer)
  flushTimer = setTimeout(flushPersistedDrafts, FLUSH_DELAY_MS)
}

if (typeof window !== 'undefined') {
  // The renderer can go away at any moment (arkd restart reloads the window):
  // land whatever is still sitting in the debounce window before it does.
  window.addEventListener('pagehide', flushPersistedDrafts)
  window.addEventListener('beforeunload', flushPersistedDrafts)
}
