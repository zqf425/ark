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
    store.seedItems([{
      item_id: 'reply', turn_id: 'turn', kind: 'assistant_message', status: 'completed',
      text: 'Last answer', created_at: '2026-12-01T10:00:00Z'
    }], 10, { pending_approvals: [], pending_user_inputs: [] })
  })
  expect(beforePaint).toHaveBeenCalledWith({ top: 4200, behavior: 'instant' })
  expect(harness.host.querySelector('.ark-stream__jump')).toBeNull()
})

it('follows late layout changes instantly until the user scrolls up', async () => {
  let resize: () => void
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback }
    observe() {}
    disconnect() {}
  })
  const store = useCodeSessionStore.getState()
  store.setDetailStatus('loading')
  harness = await mountWithProviders(<ThreadStream threadId="a" />)
  const viewport = harness.host.querySelector<HTMLDivElement>('.ark-stream__scroll')!
  const scrollTo = vi.fn()
  viewport.scrollTo = scrollTo
  await act(async () => store.setDetailStatus('ready'))
  scrollTo.mockClear()
  Object.defineProperty(viewport, 'scrollHeight', { value: 5000 })
  resize!()
  expect(scrollTo).toHaveBeenCalledWith({ top: 5000, behavior: 'instant' })

  viewport.scrollTop = 200
  await act(async () => { viewport.dispatchEvent(new Event('scroll')) })
  expect(harness.host.querySelector('.ark-stream__jump')).not.toBeNull()
  resize!()
  expect(scrollTo).toHaveBeenCalledTimes(1)
})
