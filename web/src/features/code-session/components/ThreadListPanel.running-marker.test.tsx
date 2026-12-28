// @vitest-environment jsdom
/**
 * A background sub-agent outlives the turn that spawned it: the parent's turn
 * can settle an hour before the child finishes. The rail row must keep looking
 * busy in that window, while `running` stays false so the turn spinner, the
 * completion toast and `applyRunningFlags` keep their own meaning.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ThreadSummary } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { getWorkspaceView } from '../../workspace/api/workspace-api'
import { ThreadListPanel } from './ThreadListPanel'

vi.mock('../api/threads-api', () => ({
  listThreads: vi.fn(),
  createThread: vi.fn(),
  deleteThread: vi.fn(),
  deleteThreadsByWorkspace: vi.fn(),
  forkThread: vi.fn(),
  updateThread: vi.fn(),
  exportThread: vi.fn()
}))

vi.mock('../hooks/use-thread-running', () => ({
  useThreadRunning: () => undefined
}))

vi.mock('../../workspace/api/workspace-api', () => ({
  getWorkspaceView: vi.fn().mockResolvedValue({ active: { path: '/tmp/ark', generation: 0 }, recent: [], generation: 0 })
}))

vi.mock('./ScheduleCreateDialog', () => ({
  ScheduleCreateDialog: () => null
}))

function thread(id: string, overrides: Partial<ThreadSummary> = {}): ThreadSummary {
  return {
    thread_id: id,
    title: `会话 ${id.slice(-1)}`,
    workspace: '/tmp/ark',
    created_at: '2026-10-28T00:00:00Z',
    updated_at: '2026-10-28T00:00:00Z',
    archived: false,
    running: false,
    children_active: false,
    ...overrides
  }
}

describe('rail row busy marker', () => {
  let harness: ReactHarness | null = null

  beforeEach(() => {
    installBrowserStubs()
    // restoreAllMocks in afterEach wipes the module factory's own
    // mockResolvedValue; re-seed it so the panel's workspace probe resolves.
    vi.mocked(getWorkspaceView).mockResolvedValue({ active: { path: '/tmp/ark', generation: 0 }, recent: [], generation: 0 })
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.restoreAllMocks()
  })

  it('marks a row busy when only a sub-agent is still running', async () => {
    useCodeSessionStore.getState().setThreads([
      thread('00000000-0000-0000-0000-00000000000a', { running: false, children_active: true })
    ])
    harness = await mountWithProviders(<ThreadListPanel />)
    await settle()

    const row = harness.host.querySelector('.ark-threadrow')!
    expect(row.className).toContain('is-running')
    // The bolt mark replaces the idle chat glyph, and the label says *why* the
    // row is busy: a reader must not be told the model is replying.
    const mark = row.querySelector('.ark-threadrow__mark')!
    expect(mark.getAttribute('role')).toBe('status')
    expect(mark.getAttribute('aria-label')).toContain('子 Agent')
    // Filled bolt (the live glyph) rather than the stroked idle chat glyph.
    expect(row.querySelector('.ark-threadrow__mark svg')!.getAttribute('fill')).toBe('currentColor')
  })

  it('keeps the turn wording when the thread itself has a turn in flight', async () => {
    useCodeSessionStore.getState().setThreads([
      thread('00000000-0000-0000-0000-00000000000b', { running: true, children_active: true })
    ])
    harness = await mountWithProviders(<ThreadListPanel />)
    await settle()

    const mark = harness.host.querySelector('.ark-threadrow__mark')!
    expect(mark.getAttribute('aria-label')).toContain('模型')
  })

  it('leaves an idle row on the chat glyph with no busy class', async () => {
    useCodeSessionStore.getState().setThreads([
      thread('00000000-0000-0000-0000-00000000000c', { running: false, children_active: false })
    ])
    harness = await mountWithProviders(<ThreadListPanel />)
    await settle()

    const row = harness.host.querySelector('.ark-threadrow')!
    expect(row.className).not.toContain('is-running')
    const mark = row.querySelector('.ark-threadrow__mark')!
    expect(mark.getAttribute('aria-hidden')).toBe('true')
    expect(mark.getAttribute('aria-label')).toBeNull()
  })
})
