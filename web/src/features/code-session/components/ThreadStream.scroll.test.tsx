// @vitest-environment jsdom
import { act, useLayoutEffect } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { ThreadStream } from './ThreadStream'

vi.mock('./Composer', () => ({ Composer: () => null }))
vi.mock('./SessionStatsBar', () => ({ SessionStatsBar: () => null }))
vi.mock('./ChildActivityBanner', () => ({ ChildActivityBanner: () => null, ChildActivityHint: () => null }))

installBrowserStubs()
let harness: ReactHarness

afterEach(async () => {
  await harness?.unmount()
  useCodeSessionStore.getState().resetItems()
  vi.unstubAllGlobals()
})

it('streams the active answer without revisiting the state of historical turns', async () => {
  const store = useCodeSessionStore.getState()
  harness = await mountWithProviders(<ThreadStream threadId="a" />)
  harness.host.querySelector<HTMLDivElement>('.ark-stream__scroll')!.scrollTo = vi.fn()
  const timestamp = '2026-12-01T10:00:00Z'
  const old = Array.from({ length: 30 }, (_, i) => ({
    item_id: 'q' + i, turn_id: 'old' + i, kind: 'user_message' as const,
    status: 'completed' as const, text: 'Question ' + i, created_at: timestamp
  }))
  await act(async () => store.seedItems('a', [...old, {
    item_id: 'reply', turn_id: 'active', kind: 'assistant_message', status: 'streaming',
    text: 'started', created_at: timestamp
  }], 1, {
    active_turn: { thread_id: 'a', turn_id: 'active', state: 'running', started_at: timestamp },
    pending_approvals: [], pending_user_inputs: []
  }))
  let visits = 0
  const turnState = new Proxy(useCodeSessionStore.getState().turnState, {
    get(target, key: string) {
      if (key.startsWith('old')) visits += 1
      return target[key]
    }
  })
  await act(async () => { useCodeSessionStore.setState({ turnState }) })
  visits = 0
  for (const seq of [2, 3]) {
    await act(async () => store.ingestEvent({
      kind: 'assistant_text_delta', seq, thread_id: 'a', turn_id: 'active',
      item_id: 'reply', timestamp, delta: ' more'
    }))
  }
  expect(visits).toBe(0)
  await vi.waitFor(() => expect(harness.host.querySelector('#ark-turn-active')?.textContent).toContain('started more more'))
  await act(async () => store.ingestEvent({ kind: 'turn_completed', seq: 4, thread_id: 'a', turn_id: 'active', timestamp }))
  expect(harness.host.querySelector('#ark-turn-active')?.textContent).toContain('started more more')
})

it('shows the latest message before paint when history arrives after thread selection', async () => {
  const store = useCodeSessionStore.getState()
  store.setDetailStatus('loading')
  const scrollTo = vi.fn()
  const beforePaint = vi.fn()

  function Canvas(): JSX.Element {
    const ready = useCodeSessionStore((s) => s.detailStatus === 'ready')
    useLayoutEffect(() => {
      if (ready) beforePaint(scrollTo.mock.lastCall?.[0])
    }, [ready])
    return <ThreadStream threadId="a" />
  }

  harness = await mountWithProviders(<Canvas />)
  const viewport = harness.host.querySelector<HTMLDivElement>('.ark-stream__scroll')!
  // jsdom has no layout or scrolling. Only the rendered reply adds overflow.
  viewport.scrollTo = scrollTo
  Object.defineProperty(viewport, 'scrollHeight', { get: () => viewport.querySelector('.ark-turn') ? 4200 : 0 })
  await act(async () => {
    store.seedItems('a', [{
      item_id: 'reply', turn_id: 'turn', kind: 'assistant_message', status: 'completed',
      text: 'Last answer', created_at: '2026-12-01T10:00:00Z'
    }], 10, { pending_approvals: [], pending_user_inputs: [] })
  })
  expect(beforePaint).toHaveBeenCalledWith({ top: 4200, behavior: 'instant' })
  expect(viewport.classList.contains('is-at-bottom')).toBe(true)
  expect(harness.host.querySelector('.ark-stream__jump')).toBeNull()
})

it('follows content and viewport size changes until the user scrolls up', async () => {
  const resize = new Map<Element, () => void>()
  vi.stubGlobal('ResizeObserver', class {
    constructor(private readonly callback: () => void) {}
    observe(target: Element) { resize.set(target, this.callback) }
    disconnect() { resize.clear() }
  })
  const store = useCodeSessionStore.getState()
  store.setDetailStatus('loading')
  harness = await mountWithProviders(<ThreadStream threadId="a" />)
  const viewport = harness.host.querySelector<HTMLDivElement>('.ark-stream__scroll')!
  const content = viewport.querySelector('.ark-stream__content')!
  const scrollTo = vi.fn()
  viewport.scrollTo = scrollTo
  await act(async () => store.setDetailStatus('ready'))
  scrollTo.mockClear()
  Object.defineProperty(viewport, 'scrollHeight', { value: 5000 })
  resize.get(content)?.()
  expect(scrollTo).toHaveBeenCalledWith({ top: 5000, behavior: 'instant' })
  scrollTo.mockClear()
  resize.get(viewport)?.()
  expect(scrollTo).toHaveBeenCalledWith({ top: 5000, behavior: 'instant' })

  viewport.scrollTop = 200
  await act(async () => { viewport.dispatchEvent(new Event('scroll')) })
  expect(viewport.classList.contains('is-at-bottom')).toBe(false)
  resize.get(content)?.()
  resize.get(viewport)?.()
  expect(scrollTo).toHaveBeenCalledTimes(1)
})

it('anchors jump to latest to the variable-height composer and hides it on return', async () => {
  useCodeSessionStore.getState().setDetailStatus('loading')
  harness = await mountWithProviders(<ThreadStream threadId="a" />)
  const viewport = harness.host.querySelector<HTMLDivElement>('.ark-stream__scroll')!
  viewport.scrollTo = vi.fn()
  await act(async () => useCodeSessionStore.getState().setDetailStatus('ready'))
  Object.defineProperty(viewport, 'scrollHeight', { value: 5000 })
  viewport.scrollTop = 200
  await act(async () => { viewport.dispatchEvent(new Event('scroll')) })

  const jump = harness.host.querySelector<HTMLButtonElement>('.ark-composer-stack > .ark-stream__jump')
  expect(jump).not.toBeNull()
  await act(async () => jump!.click())
  expect(viewport.scrollTop).toBe(viewport.scrollHeight)
  expect(harness.host.querySelector('.ark-stream__jump')).toBeNull()
})
