/**
 * Chat header telemetry line: turns, active duration, context fill, prompt
 * cache hit rate and the latest token rate — the facts the design puts under
 * the thread title.
 *
 * Everything numeric is authoritative: turns and rounds come from the fold of
 * the runtime's `usage` events (seeded once from `GET /v1/threads/{id}/usage`),
 * the clock is the aggregate's `active_ms` (wall clock with user-gate waits
 * excluded, extended live while a turn runs), the context percentage divides
 * the latest prompt-token total by the effective model's real window, and the
 * rate is the latest round's measured throughput. No value is invented.
 */
import { memo, useEffect, useState } from 'react'
import { useI18n } from '../../../shared/i18n'
import { formatTokens } from '../../../shared/format'
import { getThreadUsage } from '../api/threads-api'
import { useCodeSessionStore } from '../state/store'
import { gatePendingSince, liveActiveMs } from './session-stats'
import { useClockTick } from './use-clock-tick'
import { useDurationFormat } from '../hooks/use-duration-words'
import { useContextLimit } from '../hooks/use-context-limit'

type Stats = {
  owner: string | null
  turns: number | null
  roundsCount: number | null
}

const EMPTY_STATS: Stats = { owner: null, turns: null, roundsCount: null }

export const SessionStatsBar = memo(function SessionStatsBar({ threadId }: { threadId: string | null }): JSX.Element | null {
  const { t, locale } = useI18n()
  const usage = useCodeSessionStore((s) => s.usage)
  const usageTurns = useCodeSessionStore((s) => s.usageTurns)
  const streamError = useCodeSessionStore((s) => s.streamError)
  const [stats, setStats] = useState<Stats>(EMPTY_STATS)
  const beginThreadUsage = useCodeSessionStore((s) => s.beginThreadUsage)
  const noteThreadUsage = useCodeSessionStore((s) => s.noteThreadUsage)
  const cancelThreadUsage = useCodeSessionStore((s) => s.cancelThreadUsage)
  const noteThreadRounds = useCodeSessionStore((s) => s.noteThreadRounds)
  const providerId = useCodeSessionStore((s) => (threadId ? s.threadRuntime[threadId]?.provider_id : undefined))
  const model = useCodeSessionStore((s) => (threadId ? s.threadRuntime[threadId]?.model : undefined))
  const reading = useContextLimit(providerId ?? null, model ?? null)

  useEffect(() => {
    if (!threadId) {
      setStats(EMPTY_STATS)
      return
    }
    const current = useCodeSessionStore.getState()
    // A detail load may already have seeded the aggregate. Live samples extend
    // it in the store, so mounting the line must not replay the whole log.
    if (current.usage !== null && current.usageTurns !== null) return
    const request = beginThreadUsage(threadId)
    const controller = new AbortController()
    setStats((current) => (current.owner === threadId ? current : { owner: threadId, turns: null, roundsCount: null }))
    void getThreadUsage(threadId, controller.signal).then((usage) => {
      if (controller.signal.aborted || !noteThreadUsage(usage, request)) return
      setStats({ owner: threadId, turns: usage.turns, roundsCount: usage.samples })
      noteThreadRounds(usage)
    }).catch(() => {
      cancelThreadUsage(request)
      // Keep the last verified numbers: a diagnostics outage is not zero usage.
    })
    return () => {
      controller.abort()
      cancelThreadUsage(request)
    }
  }, [threadId, beginThreadUsage, cancelThreadUsage, noteThreadUsage, noteThreadRounds])

  const visible = stats.owner === threadId ? stats : null
  const turns = visible?.turns ?? usageTurns ?? null
  const roundsCount = usage?.samples ?? visible?.roundsCount ?? null
  const activeTurnId = useCodeSessionStore((s) => s.activeTurnId)
  const gateFreezeAt = useCodeSessionStore((s) => (activeTurnId == null ? null : gatePendingSince(activeTurnId, s)))
  const turnLastEventAt = useCodeSessionStore((s) => (activeTurnId ? s.turnLastEventAt[activeTurnId] ?? null : null))
  const nowMs = useClockTick(activeTurnId != null)
  // Subscribe to scalars, not the rounds array: every streamed delta replaces
  // `rounds` with a new array, so a whole-array subscription would re-render
  // this bar on every token even though memo() cannot see store updates.
  const hasPerTurnRows = useCodeSessionStore((s) => s.rounds.length > 0)
  const settledMs = useCodeSessionStore((s) => {
    let settled = 0
    for (const row of s.rounds) {
      if (row.turnId !== s.activeTurnId) settled += Math.max(0, row.activeMs ?? 0)
    }
    return settled
  })
  const activeReportedMs = useCodeSessionStore((s) => {
    if (s.activeTurnId == null) return null
    return s.rounds.find((row) => row.turnId === s.activeTurnId)?.activeMs ?? null
  })
  const liveMs =
    activeTurnId != null
      ? liveActiveMs(
          [{ turnId: activeTurnId, durationMs: 0, activeMs: activeReportedMs }],
          activeTurnId,
          nowMs,
          turnLastEventAt,
          gateFreezeAt
        )
      : null
  const seedMs = usage?.activeMs ?? null
  const totalMs = (() => {
    if (hasPerTurnRows) return settledMs + (liveMs ?? 0)
    if (liveMs != null) return Math.max(seedMs ?? 0, liveMs)
    return seedMs ?? 0
  })()
  const totalClock = useDurationFormat(totalMs, roundsCount != null && totalMs > 0)

  // Every hook above must run on every render: an early return in front of them
  // is a white screen the moment the guard becomes reachable (no thread selected
  // while the line is mounted).
  if (!threadId) return null

  const number = (value: number): string => new Intl.NumberFormat(locale).format(value)
  const limit = reading.window && reading.window > 0 ? reading.window : null
  const used = usage?.lastPromptTokens ?? null
  const percent = limit && used != null ? Math.round(Math.min(1, Math.max(0, used / limit)) * 100) : null
  const rate = usage?.lastRoundTokensPerSec ?? null
  // Prompt-cache hit rate: only authoritative hit/miss counters, never a
  // guessed zero. A missing pair (the provider did not report it) renders as
  // "—" and the title says so.
  const cacheHit = usage?.cacheHitTokens ?? null
  const cacheMiss = usage?.cacheMissTokens ?? null
  const cacheTotal = cacheHit != null && cacheMiss != null ? cacheHit + cacheMiss : null
  const cacheRate = cacheTotal != null && cacheTotal > 0 && cacheHit != null ? cacheHit / cacheTotal : null
  const cachePercent = cacheRate == null ? null : Math.round(cacheRate * 100)
  const cacheApprox = usage?.cacheHitRateApproximate === true
  const cacheTitle = cacheRate == null
    ? t('canvas.usage.cacheUnavailable')
    : cacheApprox
      ? t('canvas.usage.cacheApproxTitle')
      : t('canvas.usage.cacheTitle')

  return (
    <div className="ark-chatmeta" role="group" aria-label={t('canvas.stats.aria')}>
      <span className="ark-chatmeta__item" title={t('canvas.stats.turnsTitle')}>
        <i>{t('canvas.meta.turns')}</i>
        <b>{number(turns ?? 0)}</b>
      </span>
      <span className="ark-chatmeta__item" title={t('canvas.stats.durationTitle')}>
        <i>{t('canvas.meta.time')}</i>
        <b>{totalClock.span}</b>
      </span>
      <span className="ark-chatmeta__item" title={limit == null ? t('canvas.context.noLimit') : t('canvas.context.title')}>
        <i>{t('canvas.meta.context')}</i>
        <b>{percent == null ? '·' : t('canvas.meta.percent', { percent })}</b>
      </span>
      <span className="ark-chatmeta__item" title={cacheTitle}>
        <i>{t('canvas.meta.cache')}</i>
        <b>{cachePercent == null ? '—' : `${cacheApprox ? '~' : ''}${t('canvas.meta.percent', { percent: cachePercent })}`}</b>
      </span>
      <span className="ark-chatmeta__item" title={t('canvas.usage.speedTitle')}>
        <i>{t('canvas.meta.rate')}</i>
        <b>{rate == null ? '—' : t('canvas.usage.speed', { rate: number(Math.round(rate)) })}</b>
      </span>
      {usage ? (
        <span className="ark-chatmeta__item ark-chatmeta__detail" title={t('canvas.usage.title')}>
          {t('canvas.stats.tokens', {
            total: formatTokens(usage.totalTokens),
            prompt: formatTokens(usage.promptTokens),
            completion: formatTokens(usage.completionTokens)
          })}
        </span>
      ) : null}
      {streamError ? <span className="ark-chatmeta__item is-error">{streamError}</span> : null}
    </div>
  )
})
