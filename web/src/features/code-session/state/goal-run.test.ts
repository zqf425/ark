import { describe, expect, it } from 'vitest'
import { applyEvent, emptyItemsState } from './items-reducer'

const base = { thread_id: '00000000-0000-0000-0000-00000000000a', timestamp: '2026-12-01T00:00:00Z' }
const run = { status: 'active' as const, turns: 1, max_turns: 8 }

describe('Goal event projection', () => {
  it('refreshes the visible workbench and keeps todos intact as a run advances', () => {
    const todos = [{ id: '1', title: 'check', status: 'pending' as const }]
    const initial = applyEvent(emptyItemsState(), { kind: 'todos_updated', ...base, seq: 1, todos })
    const started = applyEvent(initial, { kind: 'goal_run_updated', ...base, seq: 2, run, goal: 'ship' })
    const paused = applyEvent(started, {
      kind: 'goal_run_updated', ...base, seq: 3, goal: 'ship', run: { ...run, status: 'paused' }
    })
    expect(started.plan).toEqual({ todos, goal: 'ship', goal_run: run })
    expect(paused.plan.goal_run?.status).toBe('paused')
    expect(paused.workbenchRevision).toBe(3)
    const replaced = applyEvent(paused, { kind: 'goal_updated', ...base, seq: 4, goal: 'next' })
    const cleared = applyEvent(paused, { kind: 'goal_cleared', ...base, seq: 4 })
    expect(replaced.plan).toEqual({ todos, goal: 'next' })
    expect(cleared.plan).toEqual({ todos })
  })
})
