// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../../code-session/state/store'
import { getPlan } from '../api/workbench-api'
import { PlanPanel } from './PlanPanel'

vi.mock('../api/workbench-api', () => ({
  getPlan: vi.fn(),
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
