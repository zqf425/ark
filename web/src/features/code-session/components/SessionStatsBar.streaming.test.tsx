// @vitest-environment jsdom
import { act, Profiler } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import { applyEvent } from '../state/items-reducer'
import { getThreadUsage } from '../api/threads-api'
import { useCodeSessionStore as store } from '../state/store'
import type { ItemsSnapshot } from '../state/types'
import { SessionStatsBar } from './SessionStatsBar'

installBrowserStubs()
vi.mock('../api/threads-api', () => ({ getThreadUsage: vi.fn() }))
vi.mock('../../providers/api/providers-api', () => ({ getProviderContextWindow: async () => ({}) }))

const thread = 'thread'
const turn = 'live'
const start = Date.parse('2026-12-24T00:00:00Z')
const at = (ms: number) => new Date(start + ms).toISOString()
const runtime = {
  active_turn: { turn_id: turn, thread_id: thread, state: 'running', started_at: at(0) },
  pending_approvals: [], pending_user_inputs: []
}

function seedUsage(count: number, activeMs: number) {
  const counters = { samples: 1, prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 }
  const response = {
    ...counters, thread_id: thread, turns: count + 1, samples: count + 1,
    turn_usage: [
      ...Array.from({ length: count }, (_, i) => ({ ...counters, turn_id: String(i), active_ms: 1000 })),
      { ...counters, turn_id: turn, active_ms: activeMs }
    ]
  }
  const { beginThreadUsage, noteThreadUsage } = store.getState()
  expect(noteThreadUsage(response, beginThreadUsage(thread))).toBe(true)
}

describe('SessionStatsBar streaming clock', () => {
  let view: ReactHarness

  beforeEach(() => {
    vi.useFakeTimers({ now: start })
    vi.mocked(getThreadUsage).mockReset()
    store.getState().seedItems(thread, [], 0, runtime, start)
  })

  afterEach(async () => {
    await view?.unmount()
    store.getState().resetItems()
    vi.useRealTimers()
  })

  it('distinguishes missing history from a verified zero and keeps live usage after a failed load', async () => {
    let rejectUsage!: (reason: Error) => void
    vi.mocked(getThreadUsage).mockReturnValueOnce(new Promise((_, reject) => { rejectUsage = reject }))
    view = await mountWithProviders(<SessionStatsBar threadId={thread} />)
    expect.soft(view.text()).toContain('轮次—')
    expect(view.text()).not.toContain('历史用量不可用')
    await act(async () => rejectUsage(new Error('usage unavailable')))
    expect.soft(view.text()).toContain('历史用量不可用')
    act(() => store.getState().ingestEvent({
      kind: 'usage', seq: 1, timestamp: at(25), thread_id: thread, turn_id: turn,
      usage: { total_tokens: 110, prompt_tokens: 100, completion_tokens: 10 }
    }))
    expect.soft(view.text()).toContain('仅实时用量')
    expect(store.getState().usage?.totalTokens).toBe(110)
    expect.soft(view.text()).toContain('轮次—')

    // A fresh snapshot after a rewind can legitimately report zero turns.
    act(() => {
      store.getState().seedItems(thread, [], 2, { pending_approvals: [], pending_user_inputs: [] })
      const request = store.getState().beginThreadUsage(thread)
      store.getState().noteThreadUsage({
        thread_id: thread, turns: 0, samples: 0, prompt_tokens: 0, completion_tokens: 0,
        total_tokens: 0, turn_usage: [], last_seq: 2
      }, request)
    })
    expect(view.text()).toContain('轮次0')
    expect(view.text()).not.toContain('仅实时用量')
  })

  it('applies the stats fallback through the same coverage boundary as the detail load', async () => {
    const sample = { total_tokens: 110, prompt_tokens: 100, completion_tokens: 10, duration_ms: 25 }
    vi.mocked(getThreadUsage).mockResolvedValueOnce({
      ...sample, thread_id: thread, turns: 1, samples: 1, last_seq: 11,
      turn_usage: [{ ...sample, turn_id: turn, samples: 1 }]
    })
    store.getState().seedItems(thread, [], 10, runtime, start)
    view = await mountWithProviders(<SessionStatsBar threadId={thread} />)
    act(() => store.getState().ingestEvent({
      kind: 'usage', seq: 11, timestamp: at(25), thread_id: thread, turn_id: turn, usage: sample
    }))
    expect(view.text()).toContain('110')
    expect(store.getState().rounds[0]?.durationMs).toBe(25)
    expect(getThreadUsage).toHaveBeenCalledTimes(1)
  })

  it('does not render or scan history for individual text deltas between ticks', async () => {
    seedUsage(1000, 0)
    let renders = 0
    let iterated = 0
    let historyReads = 0
    view = await mountWithProviders(
      <Profiler id="stats" onRender={() => renders++}><SessionStatsBar threadId={thread} /></Profiler>
    )
    expect(view.text()).toContain('16分40秒')
    renders = 0
    let snapshot: ItemsSnapshot = store.getState()
    for (let seq = 1; seq <= 20; seq++) {
      snapshot = applyEvent(snapshot, {
        kind: 'assistant_text_delta', seq, timestamp: at(seq * 10),
        thread_id: thread, turn_id: turn, item_id: 'reply', delta: 'x'
      })
      // Instrument only the view's reads, keeping the reducer's immutable copy separate.
      const rounds = new Proxy(snapshot.rounds, {
        get(target, key, receiver) {
          if (key === Symbol.iterator) return function* () {
            for (const row of target) {
              iterated++
              yield row
            }
          }
          if (typeof key === 'string' && Number(key) < 1000) historyReads++
          return Reflect.get(target, key, receiver)
        }
      })
      act(() => store.setState({ ...snapshot, rounds }))
    }
    expect(snapshot.rounds[1000]?.activeMs).toBe(200)
    expect({ renders, iterated, historyReads }).toEqual({ renders: 0, iterated: 0, historyReads: 0 })
    act(() => { vi.advanceTimersByTime(1000) })
    expect(view.text()).toContain('16分41秒')
    expect({ renders, iterated, historyReads }).toEqual({ renders: 1, iterated: 0, historyReads: 0 })
  })

  it('does not keep a private turn count after a later detail seed for the same thread', async () => {
    vi.mocked(getThreadUsage).mockResolvedValueOnce({
      thread_id: thread, turns: 3, samples: 3, total_tokens: 6, prompt_tokens: 3, completion_tokens: 3,
      turn_usage: []
    })
    view = await mountWithProviders(<SessionStatsBar threadId={thread} />)
    expect(view.text()).toContain('轮次3')
    act(() => {
      store.getState().seedItems(thread, [], 10, runtime, start)
      seedUsage(1, 100)
    })
    expect(view.text()).toContain('轮次2')
  })

  it('freezes through local approval and resumes only at durable resolution', async () => {
    seedUsage(1, 2000)
    view = await mountWithProviders(<SessionStatsBar threadId={thread} />)
    const { ingestEvent, noteApprovalResolved } = store.getState()
    const gate = { thread_id: thread, turn_id: turn, approval_id: 'ask' }
    act(() => ingestEvent({
      ...gate, kind: 'approval_requested', seq: 1, timestamp: at(1000), tool: 'bash', summary: 'run'
    }))
    expect(view.text()).toContain('用时4秒')
    act(() => noteApprovalResolved('ask', true))
    act(() => { vi.advanceTimersByTime(5000) })
    expect(view.text()).toContain('用时4秒')
    act(() => ingestEvent({
      ...gate, kind: 'approval_resolved', seq: 2, timestamp: at(5000), approved: true
    }))
    act(() => { vi.advanceTimersByTime(2000) })
    expect(view.text()).toContain('用时6秒')
    act(() => ingestEvent({
      kind: 'turn_completed', seq: 3, timestamp: at(8000), thread_id: thread, turn_id: turn
    }))
    expect(view.text()).toContain('用时7秒')
    act(() => { vi.advanceTimersByTime(4000) })
    expect(view.text()).toContain('用时7秒')
  })

  it('refreshes settled and live spans on a new usage seed and clears both on a thread switch', async () => {
    seedUsage(1, 2000)
    view = await mountWithProviders(<SessionStatsBar threadId={thread} />)
    expect(view.text()).toContain('用时3秒')
    act(() => {
      store.getState().seedItems(thread, [], 1, runtime, start + 1000)
      seedUsage(2, 5000)
    })
    expect(view.text()).toContain('用时7秒')
    act(() => { vi.advanceTimersByTime(1000) })
    expect(view.text()).toContain('用时8秒')
    act(() => {
      store.getState().resetItems()
      store.getState().seedItems('next', [], 0, { pending_approvals: [], pending_user_inputs: [] })
      const request = store.getState().beginThreadUsage('next')
      store.getState().noteThreadUsage({
        thread_id: 'next', turns: 1, samples: 1, prompt_tokens: 0, completion_tokens: 1,
        total_tokens: 1, active_ms: 9000, turn_usage: []
      }, request)
    })
    await view.render(<SessionStatsBar threadId="next" />)
    expect(view.text()).toContain('用时9秒')
  })
})
