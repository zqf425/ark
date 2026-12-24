/**
 * Pure formatting for the session statistics strip.
 *
 * Wall time is owned by the runtime (`GET /v1/threads/{id}/usage`), not guessed
 * from renderer timestamps; this module only folds the reported spans and
 * renders a numeric clock so no user-facing prose is hardcoded here.
 */
import type { ItemsSnapshot, RoundTiming } from '../state/types'
import { totalActiveMs } from '../state/rounds'

type GateClockState = Pick<ItemsSnapshot, 'approvals' | 'userInputs' | 'pendingGateCounts' | 'turnLastEventAt'>

/**
 * Freeze horizon for one turn. The reducer's O(1) count guards the history
 * scan; most transcript rows therefore never touch gate records. A local
 * resolution keeps the count until durable SSE confirms it, so the absence of
 * a pending-status row freezes at the last event instead of extending to now.
 */
export function gatePendingSince(turnId: string, state: GateClockState): number | null {
  if ((state.pendingGateCounts[turnId] ?? 0) <= 0) return null
  let earliest = Number.POSITIVE_INFINITY
  for (const approval of Object.values(state.approvals)) {
    if (approval.turn_id !== turnId || approval.status !== 'pending') continue
    const requestedAt = Date.parse(approval.requested_at)
    if (Number.isFinite(requestedAt)) earliest = Math.min(earliest, requestedAt)
  }
  for (const input of Object.values(state.userInputs)) {
    if (input.turn_id !== turnId || input.status !== 'pending') continue
    const requestedAt = Date.parse(input.requested_at)
    if (Number.isFinite(requestedAt)) earliest = Math.min(earliest, requestedAt)
  }
  return Number.isFinite(earliest) ? earliest : state.turnLastEventAt[turnId] ?? null
}

/**
 * Localized unit words for `formatDurationWords`. Each one takes the count and
 * returns the rendered unit (`3时` / `3h`), so pluralization stays in the
 * catalog rather than in this module.
 */
export type DurationUnitWords = {
  hours: (count: number) => string
  minutes: (count: number) => string
  seconds: (count: number) => string
}

/**
 * Elapsed time spelled out with localized unit words (`10时45分3秒`).
 *
 * Units come from the caller's translator (the `formatRelative` pattern),
 * so this module stays free of React and of hardcoded user prose. Leading
 * zero units are dropped — `1时2秒` reads better than `1时0分2秒` — and a
 * sub-second span still prints `0秒` instead of an empty string.
 *
 * Deliberately NOT named `formatElapsed`: `state/live-activity.ts` already
 * exports that name for the in-flight `m:ss` readout, and two identical names
 * rendering different things is exactly the drift this repo forbids.
 */
export function formatDurationWords(
  ms: number,
  units: DurationUnitWords
): string {
  // `Math.max(0, NaN)` is still NaN, so non-finite spans are clamped first
  // rather than leaking `NaN秒` into the header.
  const total = Number.isFinite(ms) ? Math.floor(Math.max(0, ms) / 1000) : 0
  const hours = Math.floor(total / 3600)
  const minutes = Math.floor((total % 3600) / 60)
  const seconds = total % 60
  const parts: string[] = []
  if (hours > 0) parts.push(units.hours(hours))
  // Minutes stay visible once hours are shown, so `1时0分` never collapses
  // into a misleading `1时`.
  if (hours > 0 || minutes > 0) parts.push(units.minutes(minutes))
  parts.push(units.seconds(seconds))
  return parts.join('')
}

/**
 * Sum of one turn's measured model rounds (the "model time" readout). A live
 * round without a recorded duration contributes 0 rather than blocking the
 * row's clock.
 */
export function turnDurationMs(rounds: readonly RoundTiming[], turnId: string): number {
  return rounds.reduce(
    (total, round) => (round.turnId === turnId && Number.isFinite(round.durationMs) ? total + Math.max(0, round.durationMs) : total),
    0
  )
}

/**
 * One turn's active span: the server-folded wall clock with user-gate waits
 * excluded. `null` when the runtime has not reported one for this turn — an
 * unknown clock renders nothing instead of a confident 0.
 */
export function turnActiveMs(rounds: readonly RoundTiming[], turnId: string): number | null {
  const round = rounds.find((entry) => entry.turnId === turnId)
  return round && round.activeMs != null && Number.isFinite(round.activeMs) ? round.activeMs : null
}

/**
 * Live estimate for a turn that is still running: the last server-reported
 * active span extended by the wall time up to `now` — or up to the moment a
 * gate opened, whichever is earlier. A pending gate freezes the clock at the
 * instant the user was asked (its `requested_at`), so the rendered clock
 * neither runs against a thinking user nor jumps backwards when the gate
 * appears after the mount.
 */
export function liveActiveMs(
  rounds: readonly RoundTiming[],
  turnId: string,
  nowMs: number,
  lastEventAtMs: number | null,
  gatePendingSinceMs: number | null
): number | null {
  const reported = turnActiveMs(rounds, turnId)
  if (lastEventAtMs === null) return reported === null ? null : Math.max(0, reported)
  const horizon = gatePendingSinceMs != null ? Math.min(nowMs, gatePendingSinceMs) : nowMs
  return Math.max(0, (reported ?? 0) + Math.max(0, horizon - lastEventAtMs))
}

/**
 * Keep the history fold local to one mounted strip. The reducer preserves
 * roundIndex while banking a delta into just the running row. A new index
 * (including HTTP seeds and resets) or a change of turn invalidates the fold.
 */
export function createSessionClockSelector() {
  let history: Pick<ItemsSnapshot, 'roundIndex' | 'activeTurnId'> & { settledMs: number } | undefined
  let sample: Omit<GateClockState, 'turnLastEventAt'> & { nowMs: number; liveMs: number } | undefined

  return (state: ItemsSnapshot, nowMs: number): number => {
    const { activeTurnId, roundIndex, rounds, pendingGateCounts, approvals, userInputs } = state
    if (history?.roundIndex !== roundIndex || history.activeTurnId !== activeTurnId) {
      const position = activeTurnId == null ? undefined : roundIndex[activeTurnId]
      const activeMs = position == null ? 0 : rounds[position]?.activeMs ?? 0
      history = { roundIndex, activeTurnId, settledMs: totalActiveMs(rounds) - Math.max(0, activeMs) }
      sample = undefined
    }

    // Sample the banked span and its matching anchor together, on a tick or
    // gate transition. Both values advance with every token between ticks.
    if (activeTurnId != null && (
      sample?.nowMs !== nowMs || sample.pendingGateCounts !== pendingGateCounts ||
      sample.approvals !== approvals || sample.userInputs !== userInputs
    )) {
      const position = roundIndex[activeTurnId]
      const row = position == null ? undefined : rounds[position]
      const liveMs = liveActiveMs(
        row ? [row] : [], activeTurnId, nowMs,
        state.turnLastEventAt[activeTurnId] ?? null, gatePendingSince(activeTurnId, state)
      ) ?? 0
      sample = { nowMs, pendingGateCounts, approvals, userInputs, liveMs }
    }
    const liveMs = sample?.liveMs ?? 0
    return rounds.length ? history.settledMs + liveMs : Math.max(state.usage?.activeMs ?? 0, liveMs)
  }
}
