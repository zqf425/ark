import { describe, expect, it } from 'vitest'
import { createStore } from 'zustand/vanilla'
import type { RuntimeEvent, ThreadUsageResponse } from '../../../shared/contracts'
import { createItemsSlice } from './items-slice'

const thread = 'thread'
const turn = 'turn'
const start = Date.parse('2026-12-24T00:00:00Z')
const at = (ms: number) => new Date(start + ms).toISOString()
const ids = { thread_id: thread, turn_id: turn }
const runtime = {
  active_turn: { ...ids, state: 'running', started_at: at(0) },
  pending_approvals: [], pending_user_inputs: []
}
const usage = { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110, duration_ms: 25 }
const context = { estimated_prompt_tokens: 80, system_tokens: 20, tool_tokens: 30, message_tokens: 25, other_tokens: 5 }

function snapshot(last_seq: number): ThreadUsageResponse {
  return {
    thread_id: thread, turns: 1, samples: 1, last_seq, ...usage, last_valid_prompt_tokens: 100,
    turn_usage: [{ turn_id: turn, samples: 1, ...usage, active_ms: 25 }]
  }
}

function sample(seq: number): RuntimeEvent {
  return { ...ids, kind: 'usage', seq, timestamp: at(25 * (seq - 10)), usage }
}

function session() {
  const store = createStore(createItemsSlice)
  const get = store.getState
  get().seedItems(thread, [], 10, runtime, start)
  const request = get().beginThreadUsage(thread)
  return { store, get, request }
}

describe('thread usage coverage', () => {
  it.each(['HTTP', 'SSE'])('counts one model call with %s first and accepts the next sample', (first) => {
    const { get, request } = session()
    if (first === 'SSE') get().ingestEvent(sample(11))
    expect(get().noteThreadUsage(snapshot(11), request)).toBe(true)
    if (first === 'HTTP') expect(get().lastSeq).toBe(10)
    get().ingestEvent(sample(11))
    get().ingestEvent(sample(11))
    expect(get().usage).toMatchObject({ samples: 1, totalTokens: 110, durationMs: 25 })
    expect(get().rounds).toEqual([{ turnId: turn, durationMs: 25, activeMs: 25 }])
    expect(get().lastSeq).toBe(11)
    expect(get().usageSeedSeq).toBe(11)
    get().ingestEvent(sample(12))
    expect(get().usage).toMatchObject({ samples: 2, totalTokens: 220, durationMs: 50 })
    expect(get().rounds[0]?.durationMs).toBe(50)
  })

  it('publishes history and the uncovered tail together, including time for the same turn', () => {
    const { store, get, request } = session()
    get().ingestEvent(sample(12))
    get().ingestEvent(sample(12))
    const commits: number[][] = []
    const unsubscribe = store.subscribe((s) => {
      const i = s.roundIndex[turn]!
      commits.push([s.usage!.totalTokens, s.rounds[i]!.durationMs, s.contextUsageSeq])
    })
    const response = { ...snapshot(11), last_context_usage: context, last_context_usage_seq: 10 }
    expect(get().noteThreadUsage(response, request)).toBe(true)
    unsubscribe()
    expect(commits).toEqual([[220, 50, 10]])
    expect(get().usageTail).toBeNull()
  })

  it('preserves intervening text and gates and closes a covered streaming window', () => {
    const { get, request } = session()
    get().noteThreadUsage(snapshot(13), request)
    get().ingestEvent({
      ...ids, kind: 'assistant_text_delta', seq: 11, timestamp: at(5), item_id: 'item', delta: 'answer'
    })
    get().ingestEvent({
      ...ids, kind: 'approval_requested', seq: 12, timestamp: at(10),
      approval_id: 'ask', tool: 'bash', summary: 'run'
    })
    expect(get().roundWindow).not.toBeNull()
    get().ingestEvent(sample(13))
    expect(get().itemsById.item?.text).toBe('answer')
    expect(get().approvals.ask?.status).toBe('pending')
    expect(get().roundWindow).toBeNull()
    expect(get().lastSeq).toBe(13)
    expect(get().usage?.samples).toBe(1)
    expect(get().rounds[0]).toMatchObject({ activeMs: 25, durationMs: 25 })
  })

  it('uses an independent strictly increasing context watermark in both directions', () => {
    const { get, request } = session()
    const response = { ...snapshot(13), last_context_usage: context, last_context_usage_seq: 13 }
    get().noteThreadUsage(response, request)
    const newer = { ...context, estimated_prompt_tokens: 95 }
    for (const seq of [12, 13]) {
      get().ingestEvent({ ...ids, kind: 'context_usage', seq, timestamp: at(30), context: newer })
      expect(get().contextUsage).toEqual(context)
    }
    get().ingestEvent({ ...ids, kind: 'context_usage', seq: 14, timestamp: at(40), context: newer })
    const next = get().beginThreadUsage(thread)
    get().noteThreadUsage({ ...response, last_seq: 14, last_context_usage_seq: 14 }, next)
    expect(get().contextUsage).toEqual(newer)
    expect(get().contextUsageSeq).toBe(14)
  })

  it('rejects an older response and releases only the matching owner and tail', () => {
    const { get, request } = session()
    get().ingestEvent(sample(11))
    const before = get()
    expect(get().noteThreadUsage(snapshot(9), request)).toBe(false)
    expect(get()).toEqual({ ...before, usageRequest: null, usageTail: null })
  })

  it('keeps the accepted watermark when a second read starts ahead of the stream', () => {
    const { get, request } = session()
    get().noteThreadUsage(snapshot(12), request)
    const next = get().beginThreadUsage(thread)
    get().ingestEvent(sample(11))
    expect(get().usageTail).toBeNull()
    expect(get().noteThreadUsage(snapshot(11), next)).toBe(false)
    expect(get().usageSeedSeq).toBe(12)
    expect(get().usage?.samples).toBe(1)
  })

  it.each(['switch', 'reload', 'rewind'])('discards old requests after %s', (action) => {
    const { get, request } = session()
    if (action === 'rewind') {
      get().ingestEvent({
        kind: 'thread_rewound', seq: 15, thread_id: thread, timestamp: at(15), rewind_from_seq: 9
      })
    } else {
      get().seedItems(action === 'switch' ? 'next' : thread, [], 15, {
        pending_approvals: [], pending_user_inputs: []
      })
    }
    const before = get()
    expect(get().noteThreadUsage(snapshot(11), request)).toBe(false)
    expect(get()).toBe(before)
  })
})
