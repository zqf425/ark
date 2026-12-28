// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../../code-session/state/store'
import { controlGoal, getPlan } from '../../plans/api/plans-api'
import { PlanPanel } from './PlanPanel'

vi.mock('../../plans/api/plans-api', () => ({
  getPlan: vi.fn(),
  controlGoal: vi.fn(),
  getChanges: vi.fn(),
  getFilePreview: vi.fn(),
  getTerminalEntries: vi.fn(),
  updateGoal: vi.fn(),
  clearGoal: vi.fn(),
  updateTodos: vi.fn()
}))

const THREAD_ID = '00000000-0000-0000-0000-00000000000a'

describe('PlanPanel visibility', () => {
  let harness: ReactHarness | null = null

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.clearAllMocks()
  })

  it('starts, pauses and resumes a bounded goal using the server plan', async () => {
    installBrowserStubs()
    const plan = { goal: 'test goal', todos: [] }
    const run = { status: 'active' as const, turns: 1, max_turns: 3 }
    vi.mocked(getPlan).mockResolvedValue(plan)
    vi.mocked(controlGoal)
      .mockResolvedValueOnce({ ...plan, goal_run: run })
      .mockResolvedValueOnce({ ...plan, goal_run: { ...run, status: 'paused' } })
      .mockResolvedValueOnce({ ...plan, goal_run: { ...run, turns: 2 } })
    useCodeSessionStore.setState({ activeThreadId: THREAD_ID, streamStatus: 'open', activeTurnId: null })
    harness = await mountWithProviders(<PlanPanel />)
    await settle()
    const host = harness.host
    const field = host.querySelector<HTMLInputElement>('input[type=number]')!
    expect(field.value).toBe('8')
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, '3')
      field.dispatchEvent(new Event('input', { bubbles: true }))
    })
    const click = async (label: string): Promise<void> => {
      const button = [...host.querySelectorAll('button')].find((node) => node.textContent === label)
      expect(button?.disabled).toBe(false)
      await act(async () => { button!.click() })
    }
    await click('启动目标')
    expect(controlGoal).toHaveBeenLastCalledWith(THREAD_ID, { action: 'start', goal: plan.goal, max_turns: 3 })
    await click('暂停')
    expect(controlGoal).toHaveBeenLastCalledWith(THREAD_ID, { action: 'pause' })
    await click('继续')
    expect(controlGoal).toHaveBeenLastCalledWith(THREAD_ID, { action: 'resume', max_turns: 3 })
    expect(host.textContent).toContain('2 / 3')
  })

  it('shows the server objective during a run even if another draft is being edited', async () => {
    installBrowserStubs()
    vi.mocked(getPlan).mockResolvedValue({ todos: [], goal: 'old' })
    useCodeSessionStore.setState({ activeThreadId: THREAD_ID, workbenchRevision: 1 })
    harness = await mountWithProviders(<PlanPanel />)
    await settle()
    const field = harness.host.querySelector('textarea')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(field, 'draft')
      field.dispatchEvent(new Event('input', { bubbles: true }))
    })
    vi.mocked(getPlan).mockResolvedValue({ todos: [], goal: 'live', goal_run: { status: 'active', turns: 1, max_turns: 8 } })
    await act(async () => { useCodeSessionStore.setState({ workbenchRevision: 2 }) })
    expect(field.value).toBe('live')
    expect(field.readOnly).toBe(true)
    vi.mocked(getPlan).mockResolvedValue({ todos: [], goal: 'live', goal_run: { status: 'paused', turns: 1, max_turns: 8 } })
    await act(async () => { useCodeSessionStore.setState({ workbenchRevision: 3 }) })
    expect(field.value).toBe('draft')
  })

  it('does not fetch when the panel is inactive even if workbenchRevision bumps', async () => {
    installBrowserStubs()
    vi.mocked(getPlan).mockResolvedValue({ todos: [] })
    useCodeSessionStore.setState({ activeThreadId: THREAD_ID, workbenchRevision: 1 })
    harness = await mountWithProviders(<PlanPanel active={false} />)
    await settle()
    expect(getPlan).not.toHaveBeenCalled()
    useCodeSessionStore.setState({ workbenchRevision: 2 })
    await settle()
    expect(getPlan).not.toHaveBeenCalled()
  })

  it('refetches when the panel becomes active even if workbenchRevision is unchanged', async () => {
    installBrowserStubs()
    vi.mocked(getPlan).mockResolvedValue({ todos: [] })
    useCodeSessionStore.setState({ activeThreadId: THREAD_ID, workbenchRevision: 1 })
    harness = await mountWithProviders(<PlanPanel active={false} />)
    await settle()
    expect(getPlan).not.toHaveBeenCalled()
    await harness.render(<PlanPanel active />)
    await settle()
    expect(getPlan).toHaveBeenCalledTimes(1)
    expect(getPlan).toHaveBeenCalledWith(THREAD_ID, expect.any(AbortSignal))
  })
})
