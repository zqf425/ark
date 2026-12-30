// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { PageSpec } from '../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle } from '../../shared/testing/react-harness'
import { AppHost } from './AppHost'
import { appPages, pageTitle } from './catalog'
import { openApp, closeApp } from './api/apps-api'

vi.mock('./api/apps-api', () => ({ openApp: vi.fn(), closeApp: vi.fn(async () => {}) }))

const page: PageSpec = {
  id: 'home', title: '示例', title_en: 'Sample', placement: 'primary_nav', route: '/apps/home',
  bundle: 'ui/index.html', required_caps: ['ui_page']
}
const app = { plugin_id: 'demo', instance: 'private', html: '<script>sentinel()</script>', permissions: [], actions: [] }

beforeEach(() => {
  installBrowserStubs()
  vi.clearAllMocks()
})

describe('catalog application host', () => {
  it('omits hidden, non-local and unavailable pages and resolves the localized title', () => {
    expect(pageTitle(page, 'en-US')).toBe('Sample')
    expect(pageTitle(page, 'zh-CN')).toBe('示例')
    expect(appPages(null)).toEqual([])
    expect(appPages({
      version: 1n, capabilities: ['ui_page'],
      catalog: { panels: [], pages: [
        page, { ...page, placement: 'hidden' }, { ...page, route: '/code' },
        { ...page, bundle: 'builtin:code' }, { ...page, bundle: '../bad' },
        { ...page, bundle: 'https://external.test' }, { ...page, required_caps: ['tool'] }
      ] }
    })).toEqual([page])
  })

  it('isolates the bundle, strips a bearer query from the base URL and closes revoked sessions', async () => {
    history.replaceState(null, '', '/?ark_token=temporary&tab=1')
    vi.mocked(openApp).mockResolvedValueOnce(app)
    const harness = await mountWithProviders(<AppHost page={page} />)
    try {
      await settle()
      expect(window.location.search).toBe('?tab=1')
      expect(localStorage.getItem('ark_token')).toBe('temporary')
      const iframe = harness.host.querySelector('iframe')!
      expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
      expect(iframe.getAttribute('referrerpolicy')).toBe('no-referrer')
      expect(iframe.srcdoc).toContain('ark-app-sdk.js')
      expect(iframe.srcdoc).toContain("default-src 'none'")
      expect(iframe.srcdoc).not.toMatch(/sentinel|temporary|private/)
      await harness.render(<AppHost />)
      expect(harness.host.querySelector('iframe')).toBeNull()
      expect(closeApp).toHaveBeenCalledWith('home', 'private')
    } finally {
      await harness.unmount()
      history.replaceState(null, '', '/')
    }
  })

  it('does not request a second SDK script in a desktop with the bundled bootstrap', async () => {
    vi.stubGlobal('__ARK_FRAME_SDK__', true)
    vi.mocked(openApp).mockResolvedValueOnce(app)
    const harness = await mountWithProviders(<AppHost page={page} />)
    try {
      await settle()
      const frame = harness.host.querySelector('iframe')!
      expect(frame.getAttribute('sandbox')).toBe('allow-scripts')
      expect(frame.srcdoc).toContain("default-src 'none'")
      expect(frame.srcdoc).toContain('script-src blob:')
      expect(frame.srcdoc).not.toMatch(/ark-app-sdk|<script|sentinel|private/)
    } finally {
      await harness.unmount()
      vi.unstubAllGlobals()
    }
  })

  it('releases an instance returned after its owning screen has already closed', async () => {
    let resolve!: (value: typeof app) => void
    vi.mocked(openApp).mockReturnValueOnce(new Promise((done) => { resolve = done }))
    const harness = await mountWithProviders(<AppHost page={page} />)
    await harness.unmount()
    resolve(app)
    await settle()
    expect(closeApp).toHaveBeenCalledWith('home', 'private')
  })
})
