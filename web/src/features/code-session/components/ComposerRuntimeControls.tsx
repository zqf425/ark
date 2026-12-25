/**
 * Composer toolbar pills, laid out like the Code composer:
 * left — the amber autonomy pill; right — workspace, context ring and the
 * combined provider:model/reasoning pill. Each picker re-reads the stored
 * overrides when it opens and writes through `PATCH /v1/threads/{id}` on
 * every change, so the value applies to the thread's next turn. Fields the
 * runtime cannot clear (provider, autonomy) are never offered as "unset":
 * the PATCH merge keeps the stored value when the patch omits a field, so
 * clearing would be a silent no-op. Empty `reasoning_effort` is the
 * documented "follow default" value.
 *
 * The new-task page mounts the same pills before any thread exists. There the
 * staged overrides live in the page (delivered to `POST /v1/threads` /
 * `PATCH /v1/threads/{id}` when the task actually starts) instead of a thread
 * record: the pills read `stagedRuntime` and write through `onStagedChange`,
 * so workspace / model / permission / reasoning stay selectable on the page.
 */
import { memo, useEffect, useMemo, useRef, useState } from 'react'
import { Button, useToast } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import type { MessageKey } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { describeError } from '../../../shared/api/error-describe'
import type { ThreadRuntimeSettings, WorkspaceView } from '../../../shared/contracts'
import { compactThread, updateThread } from '../api/threads-api'
import { pickWorkspaceFolder } from '../api/workspace-api'
import { getWorkspaceView, validateWorkspace } from '../../settings/api/workspace-api'
import { getRuntimeConfig } from '../../settings/api/settings-api'
import { useProviders } from '../../settings/hooks/use-providers'
import { commandErrorKey } from '../state/runtime-slice'
import { useCodeSessionStore } from '../state/store'
import { canSaveRuntime } from './session-runtime-guard'
import { useContextLimit, type ContextReading } from '../hooks/use-context-limit'
import { useThreadRuntime } from '../hooks/use-thread-runtime'
import { CONTEXT_CATEGORY_ORDER, contextStructure, type ContextCategoryKey, type ContextStructure } from './context-structure'
import { workspaceBasename, workspaceOptions } from './workspace-options'
import { formatTokens } from '../../../shared/format'
import { ModelProviderMenu, toModelProviderGroups } from '../../../shared/model-provider-menu'

/** Shown until the global default resolves; never persisted on its own. */
const FALLBACK_AUTONOMY = 'workspace_write'

type AutonomyValue = 'strict' | 'workspace_write' | 'unattended'

const REASONING_LABEL: Record<'off' | 'low' | 'medium' | 'high', MessageKey> = {
  off: 'session.runtime.reasoning.off',
  low: 'session.runtime.reasoning.low',
  medium: 'session.runtime.reasoning.medium',
  high: 'session.runtime.reasoning.high'
}

/** Stored values outside the accepted vocabulary fall back to "medium". */
function reasoningLabelKey(value: string): MessageKey {
  return (REASONING_LABEL as Record<string, MessageKey | undefined>)[value] ?? REASONING_LABEL.medium
}

const AUTONOMY_LABEL: Record<AutonomyValue, MessageKey> = {
  strict: 'canvas.composer.runtime.autonomy.strict',
  workspace_write: 'canvas.composer.runtime.autonomy.workspace',
  unattended: 'canvas.composer.runtime.autonomy.full'
}

const AUTONOMY_DESC: Record<AutonomyValue, MessageKey> = {
  strict: 'session.runtime.strict',
  workspace_write: 'session.runtime.workspaceWrite',
  unattended: 'session.runtime.unattended'
}

const AUTONOMY_ORDER: AutonomyValue[] = ['strict', 'workspace_write', 'unattended']

function CaretGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="10" height="10" aria-hidden="true" focusable="false" className="ark-composer__pill-caret">
      <path d="m6 9.5 6 6 6-6" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  )
}

function LockGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true" focusable="false">
      <rect x="5.5" y="10.5" width="13" height="9" rx="2.2" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <path d="M8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
    </svg>
  )
}

function FolderGlyph(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" focusable="false">
      <path
        d="M3.5 7.2c0-1 .8-1.7 1.7-1.7h4.1l2 2.2h7.5c1 0 1.7.8 1.7 1.7v8.4c0 1-.8 1.7-1.7 1.7H5.2c-1 0-1.7-.8-1.7-1.7V7.2Z"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
    </svg>
  )
}

/** Outside-click + Escape dismissal shared by every toolbar popover. */
function useDismiss(open: boolean, rootRef: React.RefObject<HTMLElement | null>, close: () => void): void {
  const closeRef = useRef(close)
  closeRef.current = close
  useEffect(() => {
    if (!open) return
    const onDown = (event: MouseEvent): void => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) closeRef.current()
    }
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') closeRef.current()
    }
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [open, rootRef])
}

/* ---------- left: amber autonomy pill ---------- */

/**
 * Shared props for the runtime pills. On a thread the overrides are read and
 * written through the thread API; on the new-task page (`stagedRuntime` set)
 * they ride the page's staged state and are committed when the task starts.
 */
export type RuntimePickerProps = {
  threadId: string | null
  /** New-task page: the staged overrides the pills render. */
  stagedRuntime?: ThreadRuntimeSettings
  /** New-task page: merge a patch into the staged overrides. */
  onStagedChange?: (patch: ThreadRuntimeSettings) => void
}

export const AutonomyPicker = memo(function AutonomyPicker({ threadId, stagedRuntime, onStagedChange }: RuntimePickerProps): JSX.Element {
  const { t } = useI18n()
  const setThreadCommandError = useCodeSessionStore((s) => s.setThreadCommandError)
  const errorKey = commandErrorKey(threadId)
  // The pill label is what the next turn would use, so it has to be this
  // thread's stored override — loaded on selection, not only on menu open.
  const persisted = useThreadRuntime(threadId, (error: unknown) =>
    setThreadCommandError(errorKey, describeError(error, translateNow))
  )
  const [defaultAutonomy, setDefaultAutonomy] = useState(FALLBACK_AUTONOMY)
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const rootRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    void getRuntimeConfig()
      .then((config) => setDefaultAutonomy(config.default_autonomy))
      .catch(() => {
        // Keep the fallback: an unreadable config must not block the toolbar.
      })
  }, [])

  // Opening the pill re-reads the stored overrides, so a copy cached since the
  // selection can never write a stale value back over another editor's change.
  const { reload } = persisted
  useEffect(() => {
    if (!open || !threadId) return
    void reload()
  }, [open, threadId, reload])

  useDismiss(open, rootRef, () => setOpen(false))

  const apply = async (patch: ThreadRuntimeSettings): Promise<void> => {
    if (!threadId || busy) return
    setBusy(true)
    try {
      await updateThread(threadId, { runtime: patch })
      // PATCH answers with the thread summary, not the merged overrides, so
      // re-read to show exactly what the server kept.
      await persisted.reload()
    } catch (error) {
      setThreadCommandError(errorKey, describeError(error, translateNow))
    } finally {
      setBusy(false)
    }
  }

  const autonomyValue = ((stagedRuntime?.autonomy ?? persisted.runtime.autonomy) || defaultAutonomy) as AutonomyValue
  const disabled = Boolean(threadId) && busy
  // New-task page: no thread to PATCH, the pick lands in the staged overrides.
  const pick = (value: AutonomyValue): void => {
    if (stagedRuntime && onStagedChange) {
      onStagedChange({ autonomy: value })
      setOpen(false)
      return
    }
    setOpen(false)
    void apply({ autonomy: value })
  }

  return (
    <div className="ark-composer__pick" ref={rootRef}>
      <button
        type="button"
        className="ark-composer__pill ark-composer__pill--autonomy"
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t('canvas.composer.runtime.autonomyAria')}
        onClick={() => setOpen((value) => !value)}
      >
        <LockGlyph />
        <span className="ark-composer__pill-label">{t(AUTONOMY_LABEL[autonomyValue])}</span>
        <CaretGlyph />
      </button>
      {open ? (
        <div className="ark-composer__popover" role="menu" aria-label={t('canvas.composer.runtime.autonomyAria')}>
          {AUTONOMY_ORDER.map((value) => (
            <button
              key={value}
              type="button"
              className="ark-composer__option"
              role="menuitemradio"
              aria-selected={autonomyValue === value}
              onClick={() => pick(value)}
            >
              {t(AUTONOMY_LABEL[value])}
              <span className="ark-composer__option-desc">{t(AUTONOMY_DESC[value])}</span>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  )
})

/* ---------- right: workspace project picker ---------- */

/**
 * One pill opens a list of the host's active + recent projects. Picking a row
 * pins the path as this thread's session-level override (`PATCH
 * /v1/threads/{id}`), so the next turn of THIS thread resolves it (runner
 * leases are per-turn); "add" opens the native folder chooser and validates
 * the path through the runtime first. The host-global root is not touched:
 * other sessions must stay free to run turns against the old default while
 * this session re-points. No path is typed by hand.
 */
export const WorkspacePicker = memo(function WorkspacePicker({ threadId, stagedRuntime, onStagedChange }: RuntimePickerProps): JSX.Element {
  const { t } = useI18n()
  const toast = useToast()
  const setThreadCommandError = useCodeSessionStore((s) => s.setThreadCommandError)
  const errorKey = commandErrorKey(threadId)
  const activeTurnId = useCodeSessionStore((s) => s.activeTurnId)
  const persisted = useThreadRuntime(threadId)
  const [view, setView] = useState<WorkspaceView | null>(null)
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [busy, setBusy] = useState(false)
  const rootRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    // The pill label falls back to the host's active workspace when this
    // thread has no override (that is exactly what a turn resolves), so load
    // the view as soon as a thread is selected — not only when the menu opens.
    let active = true
    void getWorkspaceView()
      .then((value) => { if (active) setView(value) })
      .catch(() => { /* the label then falls back to （未设置） */ })
    return () => { active = false }
  }, [threadId])

  useEffect(() => {
    if (!open) return
    let active = true
    void getWorkspaceView().then((value) => {
      if (active) setView(value)
    }).catch((error: unknown) => {
      if (active) toast.push('error', t('canvas.workspace.switchFailed'), describeError(error, translateNow))
    })
    return () => { active = false }
  }, [open, toast, t])

  useDismiss(open, rootRef, () => setOpen(false))

  const { current, options } = useMemo(
    () => workspaceOptions({
      override: stagedRuntime?.workspace ?? persisted.runtime.workspace,
      active: view?.active,
      recent: view?.recent ?? []
    }),
    [stagedRuntime?.workspace, persisted.runtime.workspace, view]
  )
  const needle = query.trim().toLowerCase()
  const filtered = needle
    ? options.filter((option) => option.label.toLowerCase().includes(needle) || option.path.toLowerCase().includes(needle))
    : options

  const staged = stagedRuntime !== undefined && onStagedChange !== undefined
  // On the new-task page nothing blocks the staged pick; on a thread the switch
  // needs the runtime form loaded and no live turn.
  const canSwitch = staged || (threadId !== null && canSaveRuntime(persisted.loadedFor, threadId) && activeTurnId === null)

  const commitWorkspace = async (
    path: string,
    messageKey: 'canvas.workspace.selected' | 'canvas.workspace.added'
  ): Promise<void> => {
    if (!canSwitch) return
    // New-task page: the pick only updates the staged overrides; the path is
    // committed to a thread when the task actually starts.
    if (staged) {
      onStagedChange?.({ workspace: path })
      toast.push('success', t(messageKey))
      setOpen(false)
      setQuery('')
      return
    }
    if (!threadId) return
    // Session-level semantics (matching mainstream coding agents): the pick
    // writes this thread's override and applies to this thread's next turn.
    // Only the model currently streaming in THIS thread blocks the change —
    // the global switch (with its process-wide busy 409) stays on the
    // settings/changes panels and is deliberately not part of this flow.
    await updateThread(threadId, { runtime: { workspace: path } })
    // Reflect the switch in the rail right away so the project grouping moves
    // with it; the next list refresh stays authoritative.
    useCodeSessionStore.getState().setThreadWorkspaceRow(threadId, path)
    const [nextView] = await Promise.all([getWorkspaceView(), persisted.reload()])
    setView(nextView)
    toast.push('success', t(messageKey))
    setOpen(false)
    setQuery('')
  }

  const selectWorkspace = async (path: string): Promise<void> => {
    if (busy || !canSwitch) return
    setBusy(true)
    try {
      await commitWorkspace(path, 'canvas.workspace.selected')
    } catch (error) {
      const detail = describeError(error, translateNow)
      setThreadCommandError(errorKey, detail)
      toast.push('error', t('canvas.workspace.switchFailed'), detail)
    } finally {
      setBusy(false)
    }
  }

  const addProject = async (): Promise<void> => {
    if (busy || !canSwitch) return
    setBusy(true)
    try {
      const picked = await pickWorkspaceFolder()
      if (!picked.path) return
      const validated = await validateWorkspace(picked.path)
      await commitWorkspace(validated.path, 'canvas.workspace.added')
    } catch (error) {
      const detail = describeError(error, translateNow)
      setThreadCommandError(errorKey, detail)
      toast.push('error', t('canvas.workspace.addFailed'), detail)
    } finally {
      setBusy(false)
    }
  }

  const busyHint = activeTurnId !== null ? t('canvas.workspace.busy') : ''
  const label = workspaceBasename(current) || t('common.notSet')

  return (
    <div className="ark-composer__pick ark-composer__pick--end" ref={rootRef}>
      <button
        type="button"
        className="ark-composer__pill"
        disabled={!threadId && !staged}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={t('canvas.composer.workspaceAria')}
        title={current || t('common.notSet')}
        onClick={() => setOpen((value) => !value)}
      >
        <FolderGlyph />
        <span className="ark-composer__pill-label">{label}</span>
        <CaretGlyph />
      </button>
      {open ? (
        <div className="ark-composer__popover ark-workspace-menu" role="group" aria-label={t('canvas.composer.workspaceAria')}>
          <label className="ark-composer__field">
            <span>{t('canvas.workspace.projects')}</span>
            <input
              type="search"
              value={query}
              placeholder={t('canvas.workspace.search')}
              onChange={(event) => setQuery(event.target.value)}
            />
          </label>
          <div className="ark-workspace-menu__list">
            {filtered.map((option) => {
              const isCurrent = option.path === current
              return (
                <button
                  key={option.path}
                  type="button"
                  className={`ark-workspace-menu__option${isCurrent ? ' is-current' : ''}`}
                  disabled={busy || !canSwitch}
                  title={busyHint || option.path}
                  onClick={() => void selectWorkspace(option.path)}
                >
                  <span className="ark-workspace-menu__label">{option.label}</span>
                  {option.parent ? <span className="ark-workspace-menu__context">{option.parent}</span> : null}
                  {isCurrent ? <span className="ark-workspace-menu__check" aria-label={t('canvas.workspace.current')}>✓</span> : null}
                </button>
              )
            })}
            {filtered.length === 0 ? (
              <p className="ark-composer__hint">{options.length === 0 ? t('canvas.workspace.empty') : t('canvas.workspace.noMatch')}</p>
            ) : null}
          </div>
          <Button size="sm" disabled={busy || !canSwitch} title={busyHint} onClick={() => void addProject()}>
            {busy ? t('common.working') : t('canvas.workspace.addProject')}
          </Button>
        </div>
      ) : null}
    </div>
  )
})

/* ---------- right: context structure + manual compaction ---------- */

const RING_SIZE = 26
const RING_RADIUS = 10.5
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS
const RING_STROKE = 2.5

const CATEGORY_LABEL: Record<ContextCategoryKey, MessageKey> = {
  tools: 'canvas.context.tools',
  system: 'canvas.context.system',
  messages: 'canvas.context.messages',
  other: 'canvas.context.other'
}

type ContextMeterValues = {
  limit: number | null
  used: number | null
  ratio: number | null
  percent: number | null
  thresholdRatio: number | null
  warn: boolean
  free: number | null
  freeRatio: number | null
  statusKey: MessageKey
}

function contextMeterValues(reading: ContextReading, used: number | null): ContextMeterValues {
  const limit = reading.window && reading.window > 0 ? reading.window : null
  const ratio = limit && used != null ? Math.min(1, Math.max(0, used / limit)) : null
  const percent = ratio == null ? null : Math.round(ratio * 100)
  const thresholdRatio =
    limit && reading.threshold != null ? Math.min(1, Math.max(0, reading.threshold / limit)) : null
  const warn = ratio != null && thresholdRatio != null && ratio >= thresholdRatio
  const free = limit && used != null ? Math.max(0, limit - used) : null
  const freeRatio = limit && free != null ? free / limit : null
  const statusKey: MessageKey = ratio == null
    ? 'canvas.context.unknownUsage'
    : ratio >= 1 && thresholdRatio != null
      ? 'canvas.context.overLimit'
      : thresholdRatio != null && ratio >= thresholdRatio
        ? 'canvas.context.nearLimit'
        : 'canvas.context.hasRoom'
  return { limit, used, ratio, percent, thresholdRatio, warn, free, freeRatio, statusKey }
}

function ContextCapacity({ meter, reading }: { meter: ContextMeterValues; reading: ContextReading }): JSX.Element {
  const { t } = useI18n()
  return (
    <>
      <div
        className={`ark-context-popover__bar ark-context-popover__bar--capacity${meter.warn ? ' is-warn' : ''}`}
        role="img"
        aria-label={t('canvas.context.capacity')}
      >
        <span className="ark-context-popover__seg ark-context-popover__seg--used" style={{ width: `${(meter.ratio ?? 0) * 100}%` }} />
        {meter.thresholdRatio != null ? (
          <span
            className="ark-context-popover__mark"
            style={{ left: `${meter.thresholdRatio * 100}%` }}
            title={t('canvas.context.threshold', { tokens: formatTokens(reading.threshold ?? 0) })}
          />
        ) : null}
      </div>
      <p className={`ark-context-popover__status${meter.warn ? ' is-warn' : ''}`}>{t(meter.statusKey)}</p>
      {meter.limit ? (
        <p className="ark-context-popover__note">
          {t('canvas.context.window', { tokens: formatTokens(meter.limit) })}
          {reading.threshold != null
            ? t('canvas.context.thresholdNote', { tokens: formatTokens(reading.threshold) })
            : ''}
        </p>
      ) : null}
      {meter.free != null && meter.freeRatio != null ? (
        <div className="ark-context-popover__rows">
          <div className="ark-context-popover__row is-free">
            <span className="ark-context-popover__swatch" />
            <span className="ark-context-popover__label">{t('canvas.context.free')}</span>
            <span className="ark-context-popover__value">
              {t('canvas.context.freeSegment', { tokens: formatTokens(meter.free), percent: Math.round(meter.freeRatio * 100) })}
            </span>
          </div>
        </div>
      ) : null}
    </>
  )
}

function ContextComposition({ structure, available }: { structure: ContextStructure; available: boolean }): JSX.Element {
  const { t } = useI18n()
  return (
    <>
      <p className="ark-context-popover__section-title">{t('canvas.context.composition')}</p>
      {available ? (
        <>
          <div className="ark-context-popover__bar" role="img" aria-label={t('canvas.context.composition')}>
            {structure.segments.filter((segment) => segment.ratio > 0).map((segment) => (
              <span
                key={segment.key}
                className={`ark-context-popover__seg ark-context-popover__seg--${segment.key}`}
                style={{ width: `${segment.ratio * 100}%` }}
              />
            ))}
          </div>
          <div className="ark-context-popover__rows">
            {CONTEXT_CATEGORY_ORDER.map((key) => {
              const segment = structure.segments.find((entry) => entry.key === key)
              if (!segment) return null
              return (
                <div className="ark-context-popover__row" key={key}>
                  <span className={`ark-context-popover__swatch ark-context-popover__seg--${key}`} />
                  <span className="ark-context-popover__label">{t(CATEGORY_LABEL[key])}</span>
                  <span className="ark-context-popover__value">
                    {t('canvas.context.segment', { tokens: formatTokens(segment.tokens), percent: Math.round(segment.ratio * 100) })}
                  </span>
                </div>
              )
            })}
          </div>
        </>
      ) : (
        <p className="ark-context-popover__note">{t('canvas.context.unknownComposition')}</p>
      )}
    </>
  )
}

function ContextPopover({
  meter,
  reading,
  structure,
  available,
  compacting,
  onCompact
}: {
  meter: ContextMeterValues
  reading: ContextReading
  structure: ContextStructure
  available: boolean
  compacting: boolean
  onCompact: () => void
}): JSX.Element {
  const { t } = useI18n()
  return (
    <div className="ark-composer__popover ark-context-popover" role="group" aria-label={t('canvas.context.title')}>
      <div className="ark-context-popover__head">
        <strong>{t('canvas.context.title')}</strong>
        <span>
          {meter.limit == null
            ? t('canvas.context.noLimit')
            : meter.used == null
              ? t('canvas.context.unknownUsage')
              : t('canvas.context.reading', {
                  used: formatTokens(meter.used),
                  limit: formatTokens(meter.limit),
                  percent: meter.percent ?? 0
                })}
        </span>
      </div>
      <ContextCapacity meter={meter} reading={reading} />
      <ContextComposition structure={structure} available={available} />
      <p className="ark-context-popover__note">{t('canvas.context.estimateHint')}</p>
      <Button size="sm" variant="primary" block disabled={compacting} onClick={onCompact}>
        {compacting ? t('common.refreshing') : t('session.context.compact')}
      </Button>
    </div>
  )
}

function useCompactContext(threadId: string | null): { compacting: boolean; compact: () => Promise<void> } {
  const { t } = useI18n()
  const toast = useToast()
  const [compacting, setCompacting] = useState(false)
  const compact = async (): Promise<void> => {
    if (!threadId || compacting) return
    setCompacting(true)
    try {
      await compactThread(threadId)
      toast.push('success', t('session.context.compacted'))
    } catch (error) {
      toast.push('error', t('session.context.compact'), describeError(error, translateNow))
    } finally {
      setCompacting(false)
    }
  }
  return { compacting, compact }
}

/**
 * The ring is the compact entry point; its popover separates authoritative
 * token capacity from the runtime-estimated request composition.
 */
export const ContextRing = memo(function ContextRing({
  threadId,
  stagedRuntime
}: {
  threadId: string | null
  stagedRuntime?: ThreadRuntimeSettings
}): JSX.Element | null {
  const { t } = useI18n()
  const usage = useCodeSessionStore((s) => s.usage)
  const contextUsage = useCodeSessionStore((s) => s.contextUsage)
  const [open, setOpen] = useState(false)
  const { compacting, compact } = useCompactContext(threadId)
  const rootRef = useRef<HTMLDivElement | null>(null)

  useDismiss(open, rootRef, () => setOpen(false))

  const structure: ContextStructure = useMemo(
    () => contextStructure(contextUsage),
    [contextUsage]
  )

  // The meter must divide by the window of the model the *next turn* uses:
  // the thread's (or staged) override pair, else the pinned default. The
  // session store keeps the thread overrides, so this follows a model switch
  // immediately; the route still owns the window arithmetic.
  const overrideProviderId = useCodeSessionStore(
    (s) => (threadId ? s.threadRuntime[threadId]?.provider_id : undefined)
  )
  const overrideModel = useCodeSessionStore(
    (s) => (threadId ? s.threadRuntime[threadId]?.model : undefined)
  )
  const reading = useContextLimit(
    stagedRuntime?.provider_id ?? overrideProviderId ?? null,
    stagedRuntime?.model ?? overrideModel ?? null
  )

  if (!threadId) return null

  const meter = contextMeterValues(reading, usage?.lastPromptTokens ?? null)

  return (
    <div className="ark-composer__pick ark-composer__pick--end" ref={rootRef}>
      <button
        type="button"
        className={`ark-composer__ring${meter.warn ? ' is-warn' : ''}`}
        aria-label={t('canvas.context.title')}
        aria-expanded={open}
        title={t('canvas.context.title')}
        onClick={() => setOpen((value) => !value)}
      >
        <svg viewBox={`0 0 ${RING_SIZE} ${RING_SIZE}`} width={RING_SIZE} height={RING_SIZE} aria-hidden="true" focusable="false">
          <circle cx={RING_SIZE / 2} cy={RING_SIZE / 2} r={RING_RADIUS} fill="none" stroke="var(--ark-bg-inset)" strokeWidth={RING_STROKE} />
          <circle
            cx={RING_SIZE / 2}
            cy={RING_SIZE / 2}
            r={RING_RADIUS}
            fill="none"
            stroke={meter.warn ? 'var(--ark-warn)' : 'var(--ark-accent)'}
            strokeWidth={RING_STROKE}
            strokeLinecap="round"
            strokeDasharray={RING_CIRCUMFERENCE}
            strokeDashoffset={RING_CIRCUMFERENCE * (1 - (meter.ratio ?? 0))}
            transform={`rotate(-90 ${RING_SIZE / 2} ${RING_SIZE / 2})`}
          />
        </svg>
        <span className="ark-composer__ring-num">{meter.percent == null ? '·' : `${meter.percent}%`}</span>
      </button>
      {open ? (
        <ContextPopover
          meter={meter}
          reading={reading}
          structure={structure}
          available={contextUsage != null}
          compacting={compacting}
          onCompact={() => void compact()}
        />
      ) : null}
    </div>
  )
})

/* ---------- right: combined provider:model / reasoning pill ---------- */

/**
 * ONE pill opens the shared two-level provider -> model menu: the left column
 * lists providers, the right column only that provider's models; picking a
 * model pins both ids together. Reasoning effort stays in the menu footer.
 */
export const ModelPicker = memo(function ModelPicker({ threadId, stagedRuntime, onStagedChange }: RuntimePickerProps): JSX.Element {
  const { t } = useI18n()
  const providers = useProviders()
  const setThreadCommandError = useCodeSessionStore((s) => s.setThreadCommandError)
  const errorKey = commandErrorKey(threadId)
  // Switching sessions remounts the composer (and this pill with it), so the
  // stored override MUST be reloaded per selection: reading it only when the
  // menu opens left the label showing the runtime default after every switch.
  const persisted = useThreadRuntime(threadId, (error: unknown) =>
    setThreadCommandError(errorKey, describeError(error, translateNow))
  )
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)

  const { reload } = persisted
  useEffect(() => {
    if (!open || !threadId) return
    void reload()
  }, [open, threadId, reload])

  const apply = async (patch: ThreadRuntimeSettings): Promise<void> => {
    if (!threadId || busy) return
    setBusy(true)
    try {
      await updateThread(threadId, { runtime: patch })
      await persisted.reload()
    } catch (error) {
      setThreadCommandError(errorKey, describeError(error, translateNow))
    } finally {
      setBusy(false)
    }
  }

  // New-task page: the pick merges into the staged overrides; a thread PATCHes
  // the stored runtime instead.
  const staged = stagedRuntime !== undefined && onStagedChange !== undefined
  const stagedApply = (patch: ThreadRuntimeSettings): void => {
    onStagedChange?.(patch)
    setOpen(false)
  }

  const groups = toModelProviderGroups(providers.providers)
  const defaultProvider = providers.providers.find((provider) => provider.is_default) ?? null
  // The provider a turn would actually use: the thread override, else the
  // configured default. The vision warning keys off it.
  const storedProviderId = stagedRuntime?.provider_id ?? persisted.runtime.provider_id
  const storedModel = stagedRuntime?.model ?? persisted.runtime.model
  const resolvedProvider =
    providers.providers.find((provider) => provider.id === (storedProviderId ?? '')) ??
    defaultProvider ??
    null
  // A pinned default model wins over the provider entry's stored `model`.
  const pinnedDefaultModel = providers.defaultModel?.trim() || defaultProvider?.model || ''
  const fallback = defaultProvider
    ? { providerId: defaultProvider.id, model: pinnedDefaultModel }
    : undefined
  const visionUnsupported = resolvedProvider !== null && resolvedProvider.supports_vision !== true

  const followsRuntimeDefault = !(storedProviderId ?? '').trim()
  const modelValue = storedModel || (followsRuntimeDefault ? pinnedDefaultModel : resolvedProvider?.model) || ''
  const providerLabel = resolvedProvider ? resolvedProvider.label ?? resolvedProvider.id : ''
  const reasoningValue = stagedRuntime?.reasoning_effort ?? persisted.runtime.reasoning_effort ?? ''
  const reasoningLabel = reasoningValue ? t(reasoningLabelKey(reasoningValue)) : t('canvas.composer.runtime.default')
  const pillLabel = [providerLabel, modelValue].filter(Boolean).join(':') || t('canvas.composer.runtime.default')
  const disabled = Boolean(threadId) && busy

  return (
    <ModelProviderMenu
      variant="flyout"
      className="ark-mpm--inline"
      menuClassName="ark-mpm__menu--above-end"
      groups={groups}
      value={{ providerId: storedProviderId ?? '', model: storedModel ?? '' }}
      fallback={fallback}
      open={open}
      onOpenChange={setOpen}
      disabled={disabled}
      ariaLabel={t('canvas.composer.runtime.modelAria')}
      title={pillLabel}
      triggerClassName="ark-composer__pill ark-composer__pill--model"
      trigger={
        <>
          <span className="ark-composer__pill-label">{pillLabel}</span>
          <span className="ark-composer__pill-effort">{reasoningLabel}</span>
          <CaretGlyph />
        </>
      }
      header={visionUnsupported ? <p className="ark-mpm__hint">{t('session.runtime.visionUnsupported')}</p> : null}
      onSelect={(selection) => {
        // Both the staged callback and the thread PATCH merge omitted fields;
        // send only the pair the operator actually changed.
        const patch = { provider_id: selection.providerId, model: selection.model }
        if (staged) stagedApply(patch)
        else void apply(patch)
      }}
      footer={(close) => (
        <div className="ark-composer__reasoning" role="group" aria-label={t('canvas.composer.runtime.reasoningAria')}>
          <button
            type="button"
            className="ark-composer__option"
            role="menuitemradio"
            aria-selected={reasoningValue === ''}
            onClick={() => {
              close()
              // Empty string is the documented "unset": the runtime drops it
              // and falls back to the provider's configured reasoning effort.
              const patch = { reasoning_effort: '' }
              if (staged) stagedApply(patch)
              else void apply(patch)
            }}
          >
            {t('canvas.composer.runtime.default')}
            <span className="ark-composer__option-desc">{t('canvas.composer.runtime.followDefault')}</span>
          </button>
          {(Object.keys(REASONING_LABEL) as Array<keyof typeof REASONING_LABEL>).map((value) => (
            <button
              key={value}
              type="button"
              className="ark-composer__option"
              role="menuitemradio"
              aria-selected={reasoningValue === value}
              onClick={() => {
                close()
                const patch = { reasoning_effort: value }
                if (staged) stagedApply(patch)
                else void apply(patch)
              }}
            >
              {t(REASONING_LABEL[value])}
            </button>
          ))}
        </div>
      )}
    />
  )
})
