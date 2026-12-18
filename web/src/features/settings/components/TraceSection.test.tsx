// @vitest-environment jsdom
/**
 * The trace section over its mocked API surface (requirement §验收 + §v2).
 *
 * Pinned here: the default state never reaches a creation endpoint (the
 * button is the only trigger), the picker loads and enables the button once
 * stats arrive, a click runs create-then-turns in order, and empty stats
 * render the empty state instead of bare charts. §v2: the timeline endpoint
 * is only hit after a chart-row click, one turn at a time, and a second
 * click on the same row collapses it again.
 */
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ThreadSummary } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle } from '../../../shared/testing/react-harness'
import {
  createAnalysisThread,
  fetchTraceStats,
  fetchTraceTimeline,
  listThreads,
  startAnalysisTurn,
  type TraceStatsResponse,
  type TraceTimeline
} from '../api/trace-api'
import { TraceSection } from './TraceSection'

vi.mock('../api/trace-api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/trace-api')>()
  return {
    ...actual,
    fetchTraceStats: vi.fn(),
    fetchTraceTimeline: vi.fn(),
    listThreads: vi.fn(),
    buildAnalysisPrompt: vi.fn(() => 'PROMPT'),
    analysisThreadTitle: vi.fn((title: string) => `AI分析-${title}`),
    createAnalysisThread: vi.fn(),
    startAnalysisTurn: vi.fn(),
    TRACE_PROMPT_JSON_LIMIT_BYTES: 8 * 1024
  }
})

const listMock = vi.mocked(listThreads)
const statsMock = vi.mocked(fetchTraceStats)
const timelineMock = vi.mocked(fetchTraceTimeline)
const createMock = vi.mocked(createAnalysisThread)
const turnMock = vi.mocked(startAnalysisTurn)

const THREAD_A = '00000000-0000-0000-0000-00000000000a'
const THREAD_B = '00000000-0000-0000-0000-00000000000b'
const TURN_1 = '00000000-0000-0000-0000-000000000001'
const TURN_2 = '00000000-0000-0000-0000-000000000002'

/**
 * jsdom does not implement `scrollIntoView`; TraceSection's row jumps call it
 * through a ref. The stub records the call so the test pins "the jump scrolls"
 * instead of silently skipping it (the same Element.prototype patching the
 * menu-placement test uses for `getBoundingClientRect`).
 */
const scrollCalls: number[] = []
const realScrollIntoView = Element.prototype.scrollIntoView as ((arg?: unknown) => void) | undefined

beforeEach(() => {
  scrollCalls.length = 0
  Element.prototype.scrollIntoView = function (): void {
    scrollCalls.push(1)
  }
})

afterEach(() => {
  if (realScrollIntoView) Element.prototype.scrollIntoView = realScrollIntoView
})

function thread(): ThreadSummary {
  return {
    thread_id: THREAD_A,
    title: '修复登录',
    created_at: '2026-11-02T00:00:00Z',
    updated_at: '2026-11-02T01:00:00Z',
    archived: false,
    running: false,
    children_active: false
  }
}

function stats(overrides: Partial<TraceStatsResponse> = {}): TraceStatsResponse {
  return {
    thread_id: THREAD_A,
    turns: 2,
    active_ms: 65_000,
    model_calls: 5,
    usage: {
      prompt_tokens: 10_271_986,
      completion_tokens: 110_471,
      total_tokens: 10_382_457,
      cache_hit_tokens: 625_792,
      cache_miss_tokens: 6_960,
      cache_hit_rate: 0.989
    },
    tool_calls: 4,
    failed_tool_calls: 1,
    active_days: 1,
    turn_stats: [
      { turn_id: TURN_1, started_at: '2026-11-02T00:00:00Z', active_ms: 30_000, active: false, model_rounds: 2, tool_calls: 2, failed_tool_calls: 0 },
      { turn_id: TURN_2, started_at: '2026-11-02T00:05:00Z', active_ms: 35_000, active: false, model_rounds: 3, tool_calls: 2, failed_tool_calls: 1 }
    ],
    tool_stats: [{ tool: 'read_file', calls: 3, failures: 0, avg_duration_ms: 120 }],
    slowest_calls: [{ seq: 9, turn_id: TURN_2, call_id: 'c1', tool: 'exec', timestamp: '2026-11-02T00:06:00Z', duration_ms: 4_000, arguments_summary: 'ls -la' }],
    errors: [{ seq: 8, turn_id: TURN_2, call_id: 'c0', tool: 'exec', timestamp: '2026-11-02T00:05:30Z', duration_ms: 200, detail: 'boom', errors: [] }],
    ...overrides
  }
}

function timeline(turnId: string): TraceTimeline {
  return {
    thread_id: THREAD_A,
    turn_id: turnId,
    spans: [
      { kind: 'user_message', started_at: '2026-11-02T00:00:00Z', text_snippet: '你好' },
      { kind: 'tool_call', started_at: '2026-11-02T00:00:05Z', duration_ms: 500, label: 'exec', text_snippet: 'ls' }
    ]
  }
}

async function pickThread(host: HTMLElement, threadId = THREAD_A): Promise<void> {
  const select = host.querySelector<HTMLSelectElement>('select')
  expect(select).toBeDefined()
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set
    setter?.call(select!, threadId)
    select!.dispatchEvent(new Event('change', { bubbles: true }))
  })
  await settle()
}

const pickFirstThread = (host: HTMLElement): Promise<void> => pickThread(host)

function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void; reject: (reason: unknown) => void } {
  let resolve!: (value: T) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail })
  return { promise, resolve, reject }
}

describe('TraceSection', () => {
  beforeEach(() => {
    installBrowserStubs()
    listMock.mockReset()
    statsMock.mockReset()
    timelineMock.mockReset()
    createMock.mockReset()
    turnMock.mockReset()
    listMock.mockResolvedValue([thread()])
    statsMock.mockResolvedValue(stats())
    timelineMock.mockResolvedValue(timeline(TURN_1))
    createMock.mockImplementation(async (title) => ({ ...thread(), thread_id: '00000000-0000-0000-0000-0000000000bb', title }))
    turnMock.mockResolvedValue({
      turn_id: '00000000-0000-0000-0000-0000000000cc',
      thread_id: '00000000-0000-0000-0000-0000000000bb',
      state: 'running',
      started_at: '2026-11-02T02:00:00Z'
    })
  })

  afterEach(async () => {
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it('renders the picker and never calls a creation endpoint on mount', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()

    expect(harness.text()).toContain('修复登录')
    // Default state is read-only: no POST path may fire before the user acts.
    expect(createMock).not.toHaveBeenCalled()
    expect(turnMock).not.toHaveBeenCalled()
    await harness.unmount()
  })

  it('enables the analyze button once the stats of the selected thread arrive', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()

    const analyzeButton = () =>
      [...harness.host.querySelectorAll('button')].find((button) => button.textContent?.includes('启动 AI 分析'))
    expect(analyzeButton()?.disabled).toBe(true)

    await pickFirstThread(harness.host)

    expect(statsMock).toHaveBeenCalledWith(THREAD_A, expect.anything())
    expect(harness.text()).toContain('read_file')
    expect(analyzeButton()?.disabled).toBe(false)
    // Loading stats is still read-only.
    expect(createMock).not.toHaveBeenCalled()
    expect(turnMock).not.toHaveBeenCalled()
    await harness.unmount()
  })

  it('drops an older reload after a newer selection completes', async () => {
    const stale = deferred<TraceStatsResponse>()
    const fresh = deferred<TraceStatsResponse>()
    statsMock.mockResolvedValueOnce(stats()).mockImplementation((id) => id === THREAD_A ? stale.promise : fresh.promise)
    listMock.mockResolvedValue([thread(), { ...thread(), thread_id: THREAD_B, title: '新会话' }])
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const reload = [...harness.host.querySelectorAll('button')].find((button) => button.textContent === '重新统计')!
    await act(async () => { reload.click() })
    expect(statsMock).toHaveBeenCalledTimes(2)
    const staleSignal = statsMock.mock.calls[1]![1]!
    await pickThread(harness.host, THREAD_B)
    expect(staleSignal.aborted).toBe(true)
    expect(statsMock).toHaveBeenCalledTimes(3)
    await act(async () => { fresh.resolve(stats({ thread_id: THREAD_B, turns: 77 })) })
    await settle()
    expect(harness.text()).toContain('77')
    await act(async () => { stale.resolve(stats({ thread_id: THREAD_A, turns: 2 })) })
    await settle()
    expect(harness.text()).toContain('77')
    expect(harness.text()).not.toContain('2 回合')
    await harness.unmount()
  })

  it('renders the session token overview with four exclusive shares and the reported hit rate', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel).not.toBeNull()
    expect(panel.textContent).toContain('会话 Token 构成')
    expect(panel.textContent).toContain('合计 token: 10,382,457')
    expect(panel.textContent).toContain('非缓存输入: 9,639,234')
    expect(panel.textContent).toContain('缓存查询未命中: 6,960')
    expect(panel.textContent).toContain('缓存命中: 625,792')
    expect(panel.textContent).toContain('输出 token: 110,471')
    expect(panel.textContent).toContain('命中率: 98.9%')
    expect(panel.textContent).toContain('百分比为占总 token')
    expect(panel.querySelector('[title*="命中 token"]')).not.toBeNull()
    expect(panel.textContent).not.toContain('供应商未上报缓存统计')
    const widths = [...panel.querySelectorAll<HTMLElement>('.ark-trace__token-segment')]
      .map((segment) => Number.parseFloat(segment.style.width))
    expect(widths).toHaveLength(4)
    expect(widths.reduce((sum, value) => sum + value, 0)).toBeCloseTo(100, 3)
    // Legend percentages match the same denominator as the bar widths.
    const shares = [...panel.querySelectorAll('.ark-trace__token-legend-item em')].map((em) => em.textContent)
    expect(shares).toEqual(['92.8%', '0.1%', '6%', '1.1%'])
    const segments = [...panel.querySelectorAll<HTMLElement>('.ark-trace__token-segment')]
      .map((segment) => [segment.className, Number.parseFloat(segment.style.width)])
    expect(segments.map(([name]) => name)).toEqual([
      'ark-trace__token-segment is-noncached',
      'ark-trace__token-segment is-miss',
      'ark-trace__token-segment is-hit',
      'ark-trace__token-segment is-output'
    ])
    // The outer panel sits between the metric cards and the charts.
    const children = [...harness.host.querySelectorAll('.ark-settings__section > *')]
    expect(children.findIndex((node) => node.classList.contains('ark-trace__metrics')))
      .toBeLessThan(children.findIndex((node) => node.classList.contains('ark-trace__token-overview')))
    expect(children.findIndex((node) => node.classList.contains('ark-trace__token-overview')))
      .toBeLessThan(children.findIndex((node) => node.classList.contains('ark-trace__charts')))
    await harness.unmount()
  })

  it('shows the frontend hit rate and a total-token share note for the pinned sample', async () => {
    statsMock.mockResolvedValue(stats({
      usage: {
        prompt_tokens: 29_806_013,
        completion_tokens: 38_509_851,
        total_tokens: 67_552_420,
        cache_hit_tokens: 28_924_864,
        cache_miss_tokens: 881_149
      }
    }))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel.textContent).toContain('命中率: 97%')
    const legend = [...panel.querySelectorAll('.ark-trace__token-legend-item')].map((node) => node.textContent?.trim())
    expect(legend).not.toContain('非缓存输入')
    expect(legend).toContain('缓存查询未命中: 881,1491.3%')
    expect(legend).toContain('缓存命中: 28,924,86442.8%')
    expect(panel.querySelector('.ark-trace__token-share-note')?.textContent).toBe('百分比为占总 token')
    await harness.unmount()
  })

  it('keeps the frontend rate when the backend aggregate omitted it', async () => {
    statsMock.mockResolvedValue(stats({
      usage: {
        prompt_tokens: 1_000,
        completion_tokens: 500,
        total_tokens: 1_500,
        cache_hit_tokens: 300,
        cache_miss_tokens: 700
      }
    }))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel.textContent).toContain('命中率: 30%')
    await harness.unmount()
  })

  it('omits the hit rate rather than faking it when miss is missing', async () => {
    statsMock.mockResolvedValue(stats({
      usage: { prompt_tokens: 1_000, completion_tokens: 500, total_tokens: 1_500, cache_hit_tokens: 300 }
    }))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel.textContent).toContain('非缓存输入: 700')
    expect(panel.textContent).not.toContain('缓存查询未命中')
    expect(panel.textContent).toContain('缓存命中: 300')
    expect(panel.textContent).not.toContain('命中率')
    await harness.unmount()
  })

  it('shows only input/output shares when no cache counter was reported', async () => {
    statsMock.mockResolvedValue(stats({
      usage: { prompt_tokens: 12, completion_tokens: 34, total_tokens: 46 }
    }))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel.textContent).toContain('非缓存输入: 12')
    expect(panel.textContent).toContain('输出 token: 34')
    expect(panel.textContent).toContain('供应商未上报缓存统计')
    expect(panel.textContent).not.toContain('缓存命中:')
    expect(panel.textContent).not.toContain('命中率')
    expect(panel.querySelectorAll('.ark-trace__token-segment')).toHaveLength(2)
    await harness.unmount()
  })

  it('marks an approximate session cache rate with the localized tag', async () => {
    statsMock.mockResolvedValue(stats({
      usage: {
        prompt_tokens: 1_000,
        completion_tokens: 200,
        total_tokens: 1_200,
        cache_hit_tokens: 900,
        cache_miss_tokens: 100,
        cache_hit_rate: 0.42,
        cache_hit_rate_approximate: true
      }
    }))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const panel = harness.host.querySelector('.ark-trace__token-overview')!
    expect(panel.textContent).toContain('命中率: 约 90%')
    expect(panel.textContent).not.toContain('供应商未上报缓存统计')
    await harness.unmount()
  })

  it('does not render the token overview without a selected thread', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()

    expect(harness.host.querySelector('.ark-trace__token-overview')).toBeNull()
    expect(harness.text()).not.toContain('会话 Token 构成')
    await harness.unmount()
  })

  it('creates the analysis session then sends the prompt on click', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    const analyzeButton = [...harness.host.querySelectorAll('button')].find((button) =>
      button.textContent?.includes('启动 AI 分析')
    )
    await act(async () => {
      analyzeButton?.click()
    })
    await settle()

    expect(createMock).toHaveBeenCalledTimes(1)
    expect(createMock).toHaveBeenCalledWith('AI分析-修复登录')
    expect(turnMock).toHaveBeenCalledTimes(1)
    expect(turnMock).toHaveBeenCalledWith('00000000-0000-0000-0000-0000000000bb', 'PROMPT')
    expect(harness.text()).toContain('分析会话已创建')
    await harness.unmount()
  })

  it('renders the empty state for a thread without any events', async () => {
    statsMock.mockResolvedValue(
      stats({
        turns: 0,
        model_calls: 0,
        usage: undefined,
        tool_calls: 0,
        failed_tool_calls: 0,
        active_ms: undefined,
        turn_stats: [],
        tool_stats: [],
        slowest_calls: [],
        errors: []
      })
    )
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    expect(harness.text()).toContain('该会话没有工具调用记录')
    expect(harness.text()).toContain('该会话没有记录错误')
    // An empty projection still enables the (harmless) trigger, but nothing
    // was auto-created by rendering it.
    expect(createMock).not.toHaveBeenCalled()
    await harness.unmount()
  })

  it('shows the load error with a retry when stats fail', async () => {
    statsMock.mockRejectedValue(new Error('HTTP 500'))
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)

    expect(harness.text()).toContain('HTTP 500')
    expect(createMock).not.toHaveBeenCalled()
    await harness.unmount()
  })

  it('never touches the timeline endpoint until a turn row is clicked', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)
    await settle()

    expect(timelineMock).not.toHaveBeenCalled()
    expect(harness.host.querySelector('.ark-gantt__list')).toBeNull()
    await harness.unmount()
  })

  it('expands one turn timeline on row click and collapses it on a second click', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)
    await settle()

    const turnRow = (index: number): HTMLButtonElement =>
      harness.host.querySelectorAll<HTMLButtonElement>('.ark-trace__turnrow')[index] as HTMLButtonElement

    await act(async () => {
      turnRow(0).click()
    })
    await settle()

    expect(timelineMock).toHaveBeenCalledTimes(1)
    expect(timelineMock).toHaveBeenCalledWith(THREAD_A, TURN_1, expect.anything())
    expect(turnRow(0).getAttribute('aria-expanded')).toBe('true')
    expect(harness.host.querySelector('.ark-gantt__list')).not.toBeNull()
    // Inline drill-down: the panel mounts inside the clicked row's own
    // wrapper (`.ark-trace__turnitem`), directly under the row — not at the
    // section bottom. This is the §v2 fix under test.
    const item = turnRow(0).closest('.ark-trace__turnitem')
    expect(item?.querySelector('.ark-timeline')).not.toBeNull()
    // The jump scrolls the expanded panel into view (stubbed above).
    expect(scrollCalls.length).toBeGreaterThan(0)

    // The second click on the same row collapses it again (no fetch refire).
    await act(async () => {
      turnRow(0).click()
    })
    await settle()

    expect(timelineMock).toHaveBeenCalledTimes(1)
    expect(turnRow(0).getAttribute('aria-expanded')).toBe('false')
    expect(harness.host.querySelector('.ark-gantt__list')).toBeNull()
    await harness.unmount()
  })

  it('switches to the other turn when a different row is clicked', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)
    await settle()

    const turnRow = (index: number): HTMLButtonElement =>
      harness.host.querySelectorAll<HTMLButtonElement>('.ark-trace__turnrow')[index] as HTMLButtonElement

    await act(async () => {
      turnRow(0).click()
    })
    await settle()
    await act(async () => {
      turnRow(1).click()
    })
    await settle()

    expect(timelineMock).toHaveBeenCalledTimes(2)
    expect(timelineMock).toHaveBeenLastCalledWith(THREAD_A, TURN_2, expect.anything())
    expect(turnRow(0).getAttribute('aria-expanded')).toBe('false')
    expect(turnRow(1).getAttribute('aria-expanded')).toBe('true')
    await harness.unmount()
  })

  it('expands the owning turn when a slow-call row jumps to it', async () => {
    const harness = await mountWithProviders(<TraceSection />)
    await settle()
    await pickFirstThread(harness.host)
    await settle()

    // The slow table renders one "定位回合" button per row; the fixture's slow
    // call belongs to the second turn.
    const locateButtons = [...harness.host.querySelectorAll<HTMLButtonElement>('button')].filter(
      (button) => button.textContent === '定位回合'
    )
    expect(locateButtons.length).toBeGreaterThan(0)
    await act(async () => {
      locateButtons[0]!.click()
    })
    await settle()

    expect(timelineMock).toHaveBeenCalledWith(THREAD_A, TURN_2, expect.anything())
    expect(harness.host.querySelector('.ark-gantt__list')).not.toBeNull()
    expect(scrollCalls.length).toBeGreaterThan(0)
    await harness.unmount()
  })
})
