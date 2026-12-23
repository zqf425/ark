// @vitest-environment jsdom
/**
 * The expanded row: the viewer seeds from the transcript route and keeps
 * polling while the run is active; the steer box sends through the API and the
 * panel re-reads the list. Ownership rules of the collapsed panel are covered
 * by the older suites; here the expansion behavior is the unit under test.
 */
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ChildRunListResponse, ChildRunSummary, ThreadDetail } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { abortChildRun, getChildRunEvents, getChildRunThread, listChildRuns, resumeChildRun, steerChildRun } from '../api/child-runs-api'
import { ChildRunsPanel } from './ChildRunsPanel'
import { ChildActivityBanner, ChildActivityHint } from './ChildActivityBanner'

vi.mock('../api/child-runs-api', () => ({
  listChildRuns: vi.fn(),
  abortChildRun: vi.fn(),
  resumeChildRun: vi.fn(),
  steerChildRun: vi.fn(),
  getChildRunThread: vi.fn(),
  getChildRunEvents: vi.fn()
}))

const listMock = vi.mocked(listChildRuns)
const steerMock = vi.mocked(steerChildRun)
const resumeMock = vi.mocked(resumeChildRun)
const abortMock = vi.mocked(abortChildRun)
const detailMock = vi.mocked(getChildRunThread)
const eventsMock = vi.mocked(getChildRunEvents)

const THREAD_A = '00000000-0000-0000-0000-00000000000a'
const CHILD = '00000000-0000-0000-0000-0000000000c1'
const TURN = '00000000-0000-0000-0000-0000000000t1'

function child(overrides: Partial<ChildRunSummary>): ChildRunSummary {
  return {
    id: CHILD,
    parent_thread_id: THREAD_A,
    parent_turn_id: TURN,
    label: 'research task',
    status: 'running',
    created_at: '2026-10-28T00:00:00Z',
    ...overrides
  }
}

function response(runs: ChildRunSummary[]): ChildRunListResponse {
  return {
    enabled: true,
    active: runs.filter((run) => run.status === 'running' || run.status === 'queued').length,
    child_runs: runs,
    aggregates: {
      queued: 0,
      running: 1,
      completed: 0,
      failed: 0,
      aborted: 0,
      tool_invocations: 0,
      usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 }
    }
  }
}

function threadDetail(lastSeq: number): ThreadDetail {
  return {
    summary: {
      thread_id: CHILD,
      title: 'research task',
      created_at: '2026-10-28T00:00:00Z',
      updated_at: '2026-10-28T00:00:00Z',
      last_seq: lastSeq,
      running: true,
      children_active: false,
      archived: false
    },
    items: [],
    child_ids: [],
    child_completions: [],
    attachment_ids: [],
    runtime: {},
    runtime_snapshot: { pending_approvals: [], pending_user_inputs: [] }
  }
}

/** Simulate a controlled-input keystroke the way jsdom can: set + input event. */
function typeInto(textarea: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
  setter.call(textarea, value)
  textarea.dispatchEvent(new Event('input', { bubbles: true }))
}

describe('ChildRunsPanel expansion and steer', () => {
  let harness: ReactHarness | null = null

  beforeEach(() => {
    installBrowserStubs()
    listMock.mockReset()
    steerMock.mockReset()
    resumeMock.mockReset()
    abortMock.mockReset()
    detailMock.mockReset()
    eventsMock.mockReset()
    useCodeSessionStore.getState().resetItems()
    useCodeSessionStore.getState().seedItems(THREAD_A, [], 0, { pending_approvals: [], pending_user_inputs: [] })
  })

  afterEach(async () => {
    await harness?.unmount()
    harness = null
    vi.useRealTimers()
  })

  it.each(['running', 'aborted'] as const)('only plain Enter sends for status %s', async (status) => {
    listMock.mockResolvedValue(response([child({ status })]))
    detailMock.mockResolvedValue(threadDetail(3))
    eventsMock.mockResolvedValue({ events: [], highest_seq: 3 })
    steerMock.mockResolvedValue({ id: CHILD, ok: true })
    resumeMock.mockResolvedValue({ id: CHILD, status: 'queued', resume_count: 1 })
    harness = await mountWithProviders(<ChildRunsPanel threadId={THREAD_A} />)
    const head = harness.host.querySelector<HTMLButtonElement>('.ark-childrow__head')!
    await act(async () => head.click())
    const input = harness.host.querySelector<HTMLTextAreaElement>('.ark-childrow__steerInput')!
    await act(async () => typeInto(input, '只看 parser'))

    const enter = async (init: KeyboardEventInit): Promise<boolean> => {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', ...init })
      await act(async () => { input.dispatchEvent(event) })
      return event.defaultPrevented
    }
    expect(await enter({ isComposing: true })).toBe(false)
    expect(await enter({ shiftKey: true })).toBe(false)
    expect(input.value).toBe('只看 parser')
    expect(steerMock).not.toHaveBeenCalled()
    expect(resumeMock).not.toHaveBeenCalled()

    expect(await enter({})).toBe(true)
    expect(status === 'running' ? steerMock : resumeMock).toHaveBeenCalledWith(THREAD_A, CHILD, '只看 parser')
    expect(steerMock.mock.calls.length + resumeMock.mock.calls.length).toBe(1)
    expect(input.value).toBe('')
  })

  it('expands a row, seeds the viewer from /thread and stops polling when settled', async () => {
    listMock.mockResolvedValue(response([child({ status: 'completed' })]))
    detailMock.mockResolvedValue(threadDetail(12))
    // A settled run: no poll scheduled after the first one.
    eventsMock.mockResolvedValue({ events: [], highest_seq: 12 })

    harness = await mountWithProviders(<ChildRunsPanel threadId={THREAD_A} />)
    await settle()
    expect(harness.text()).toContain('research task')

    const button = harness.host.querySelector<HTMLButtonElement>('.ark-childrow__head')
    expect(button).not.toBeNull()
    await harness.render(<ChildRunsPanel threadId={THREAD_A} />)
    await act(async () => button!.click())

    expect(detailMock).toHaveBeenCalledWith(THREAD_A, CHILD, expect.anything())
    expect(harness.text()).not.toContain('实时跟踪中')
  })

  it('sends the steer box text through the API and clears the draft', async () => {
    listMock.mockResolvedValue(response([child({})]))
    steerMock.mockResolvedValue({ id: CHILD, ok: true })
    // The post-action refresh re-reads the list.
    listMock.mockResolvedValueOnce(response([child({})]))
    detailMock.mockResolvedValue(threadDetail(3))
    eventsMock.mockResolvedValue({ events: [], highest_seq: 3 })

    harness = await mountWithProviders(<ChildRunsPanel threadId={THREAD_A} />)
    await settle()
    const button = harness.host.querySelector<HTMLButtonElement>('.ark-childrow__head')!
    await act(async () => button.click())

    const textarea = harness.host.querySelector<HTMLTextAreaElement>('.ark-childrow__steerInput')
    expect(textarea).not.toBeNull()
    await act(async () => typeInto(textarea!, '先跑测试再总结'))

    const send = [...harness.host.querySelectorAll<HTMLButtonElement>('.ark-childrow__steer .ark-childruns__actions button')][0]
    expect(send).toBeDefined()
    await act(async () => send!.click())

    expect(steerMock).toHaveBeenCalledWith(THREAD_A, CHILD, '先跑测试再总结')
    expect(textarea!.value).toBe('')
    expect(listMock).toHaveBeenCalledTimes(2)
  })

  it('abort from the expanded viewer calls the abort API', async () => {
    abortMock.mockResolvedValue({ id: CHILD, status: 'aborted' })
    // First load (mount) reports the run as active; the post-abort refresh
    // observes the terminal state.
    listMock.mockResolvedValue(response([child({})]))
    detailMock.mockResolvedValue(threadDetail(3))
    eventsMock.mockResolvedValue({ events: [], highest_seq: 3 })

    harness = await mountWithProviders(
      <>
        <ChildActivityBanner threadId={THREAD_A} />
        <ChildActivityHint threadId={THREAD_A} />
        <ChildRunsPanel threadId={THREAD_A} />
      </>
    )
    await settle()
    expect(harness.host.querySelector('.ark-childbanner')).not.toBeNull()
    expect(harness.host.querySelector('.ark-childhint')).not.toBeNull()
    const button = harness.host.querySelector<HTMLButtonElement>('.ark-childrow__head')!
    await act(async () => button.click())

    const buttons = [...harness.host.querySelectorAll<HTMLButtonElement>('.ark-childrow__steer .ark-childruns__actions button')]
    const abort = buttons.find((node) => node.textContent === '终止')
    expect(abort).toBeDefined()
    listMock.mockResolvedValue(response([child({ status: 'aborted' })]))
    await act(async () => abort!.click())

    expect(abortMock).toHaveBeenCalledWith(THREAD_A, CHILD)
    expect(listMock).toHaveBeenCalledTimes(2)
    expect(harness.host.querySelector('.ark-childbanner')).toBeNull()
    expect(harness.host.querySelector('.ark-childhint')).toBeNull()
    expect(harness.host.querySelector('.ark-childrow.is-open')).not.toBeNull()
  })

  it('sends the typed message to an interrupted run instead of resuming blind', async () => {
    // An interrupted child continues its own session: the box asks for the next
    // message, and the click posts exactly that text. A bare "resume" button
    // replayed the original task, which is what this replaces.
    resumeMock.mockResolvedValue({ id: CHILD, status: 'queued', resume_count: 1 })
    listMock.mockResolvedValue(response([child({ status: 'aborted' })]))
    detailMock.mockResolvedValue(threadDetail(3))
    eventsMock.mockResolvedValue({ events: [], highest_seq: 3 })

    harness = await mountWithProviders(<ChildRunsPanel threadId={THREAD_A} />)
    await settle()
    const button = harness.host.querySelector<HTMLButtonElement>('.ark-childrow__head')!
    await act(async () => button.click())

    const textarea = harness.host.querySelector<HTMLTextAreaElement>('.ark-childrow__steerInput')
    expect(textarea).not.toBeNull()
    await act(async () => typeInto(textarea!, '只看 parser 部分'))

    const send = [...harness.host.querySelectorAll<HTMLButtonElement>('.ark-childrow__steer .ark-childruns__actions button')][0]
    expect(send).toBeDefined()
    await act(async () => send!.click())

    expect(resumeMock).toHaveBeenCalledWith(THREAD_A, CHILD, '只看 parser 部分')
    expect(listMock).toHaveBeenCalledTimes(2)
  })
})
