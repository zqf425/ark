// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from './shared/testing/react-harness'
import { App } from './App'

installBrowserStubs()
let harness: ReactHarness

afterEach(async () => {
  await harness?.unmount()
  vi.unstubAllGlobals()
})

it('explains the desktop version conflict before the workspace can contact the old service', async () => {
  vi.stubGlobal('__ARK_RUNTIME_CONFLICT__', ['0.4.1', '0.2.0'])
  const fetch = vi.fn().mockRejectedValue(new Error('unexpected request'))
  vi.stubGlobal('fetch', fetch)
  harness = await mountWithProviders(<App />)
  expect(harness.text()).toContain('0.4.1')
  expect(harness.text()).toContain('0.2.0')
  expect(harness.text()).toContain('18791')
  expect(fetch).not.toHaveBeenCalled()
})

it('keeps an unknown listener out of the workspace', async () => {
  vi.stubGlobal('__ARK_RUNTIME_CONFLICT__', ['1.0.0', null])
  const fetch = vi.fn()
  vi.stubGlobal('fetch', fetch)
  harness = await mountWithProviders(<App />)
  expect(harness.text()).toContain('18791')
  expect(harness.text()).not.toContain('null')
  expect(fetch).not.toHaveBeenCalled()
})
