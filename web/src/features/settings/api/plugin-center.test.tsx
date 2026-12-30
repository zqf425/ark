// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useViewStore } from '../../shell'
import { PluginsSection } from '../components/PluginsSection'

const root = '/v1/runtime/plugin-center'
const revision = 'e'.repeat(40)
const plugin = {
  id: 'demo.tools', name: '资讯栏', author: 'Example', version: '2.0.0', description: '阅读简报',
  category: '效率', min_ark_version: '0.4.0', sha256: 'a'.repeat(64), directory: 'plugins/demo',
  tags: ['搜索'], permissions: ['agent.run'], screenshots: [], has_changelog: true,
  disabled: false, compatible: true, update_available: false
}
const catalog = { repository: 'zqf425/ark-plugins', revision, fetched_at: '2026-01-01T00:00:00Z', stale: false, plugins: [plugin] }
const preview = {
  plugin_id: plugin.id, target_version: plugin.version, kind: 'install', added_permissions: ['agent.run'],
  removed_permissions: [], disabled: false, ticket: 'ticket', revision, sha256: plugin.sha256
}
const report = { plugins: [], disabled: [], failed: [], skipped: [] }
const calls: { path: string; request: RequestInit }[] = []
let respond: (path: string) => Response | undefined
let view: ReactHarness

function find(label: string, area: ParentNode = view.host) {
  const node = Array.from(area.querySelectorAll('button')).find((item) => item.textContent?.trim() === label)
  expect(node, label).toBeDefined()
  return node!
}
async function click(el: HTMLElement) {
  await act(async () => { el.click() })
  await settle(10)
}
async function mount() {
  view = await mountWithProviders(<PluginsSection />)
  await settle(14)
}
const json = (data: unknown) => Response.json(data)
const dialog = () => view.host.querySelector<HTMLElement>('[role=dialog]')!

beforeEach(() => {
  installBrowserStubs()
  calls.length = 0
  localStorage.setItem('ark_token', 'host-secret')
  respond = () => undefined
  vi.stubGlobal('fetch', vi.fn(async (path: string, request: RequestInit) => {
    calls.push({ path, request })
    const custom = respond(path)
    if (custom) return custom
    switch (path.split('?')[0]) {
      case '/v1/runtime/plugins': return json(report)
      case '/v1/runtime/tools': return json({ version: 1, tools: [] })
      case '/v1/runtime/capabilities': return json({ capabilities: [], catalog: { pages: [], panels: [] } })
      case root: return json(catalog)
      case root + '/refresh': return json(catalog)
      case root + '/demo.tools': return json(plugin)
      case root + '/demo.tools/preview': return json(preview)
      case root + '/demo.tools/install': return json(report)
      case root + '/demo.tools/changelog': return new Response('Version two')
      case root + '/demo.tools/readme': return new Response(
        '# Read me\n\n<img src="https://bad.example/a">\n\n![image](https://bad.example/b)\n\n[Guide](guide.md)\n\n[Unsafe](javascript:bad)'
      )
      default: throw new Error('Unexpected request ' + path)
    }
  }))
})

afterEach(async () => {
  await view?.unmount()
  vi.unstubAllGlobals()
})

describe('plugin center', () => {
  it('shows expired data immediately and refreshes it only once per visit', async () => {
    respond = (path) => path.startsWith(root) ? json({ ...catalog, stale: true }) : undefined
    await mount()
    expect(view.text()).toContain('当前显示缓存目录')
    expect(calls.filter(({ path }) => path === root + '/refresh')).toHaveLength(1)
    expect(view.text()).toContain('资讯栏')
  })

  it('filters Chinese category and tag text and shows only listed updates', async () => {
    respond = (path) => path === root ? json({ ...catalog, plugins: [
      plugin, { ...plugin, id: 'other', name: '城市', category: '地图', tags: ['路线'], installed_version: '1', update_available: true }
    ] }) : undefined
    await mount()
    const field = view.host.querySelector('input[type=search]')!
    expect(field).not.toBeNull()
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, '路线')
      field.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(view.text()).not.toContain('资讯栏')
    await click(find('可更新'))
    expect(view.text()).toContain('城市')
    expect(view.text()).not.toContain('资讯栏')
  })

  it('discovers a remote package, requests one pinned review and confirms actual permissions', async () => {
    await mount()
    expect(view.text()).toContain('发现插件')
    expect(view.text()).toContain('资讯栏')
    await click(find('安装'))
    expect(dialog().textContent).toContain(catalog.repository)
    expect(dialog().textContent).toContain('agent.run')
    const submit = find('确认安装', dialog())
    expect(submit.disabled).toBe(true)
    await click(dialog().querySelector('input')!)
    await click(submit)
    const mutations = calls.filter(({ request }) => request.method === 'POST')
    expect(mutations.map(({ path }) => path)).toEqual([root + '/demo.tools/preview', root + '/demo.tools/install'])
    expect(JSON.parse(String(mutations[0]!.request.body))).toEqual({ revision })
    expect(JSON.parse(String(mutations[1]!.request.body))).toEqual({
      ticket: 'ticket', confirm: 'install', accept_permissions: true
    })
    expect(view.host.innerHTML).not.toContain('host-secret')
  })

  it('renders pinned Markdown without external images, raw HTML or unsafe links', async () => {
    await mount()
    await click(find('查看详情'))
    const md = view.host.querySelector('.ark-md')!
    expect(md.textContent).toContain('Read me')
    expect(md.querySelector('img')).toBeNull()
    expect([...md.querySelectorAll('a')].map((a) => a.href)).toEqual([
      'https://github.com/zqf425/ark-plugins/blob/' + revision + '/plugins/demo/guide.md'
    ])
    expect(calls.find(({ path }) => path.includes('/readme'))?.path).toContain('revision=' + revision)
    expect(calls.every(({ path }) => path.startsWith('/v1/runtime/'))).toBe(true)
    await click(find('更新记录'))
    expect(view.text()).toContain('Version two')
  })

  it('keeps installed management accessible offline and refreshes on demand', async () => {
    respond = (path) => path === root ? new Response('offline', { status: 503 }) : undefined
    await mount()
    await click(find('已安装'))
    expect(view.host.querySelector('#plugin-install-path')).not.toBeNull()
    await click(find('发现插件'))
    await click(find('刷新'))
    expect(view.text()).toContain('资讯栏')
  })

  it('rejects mismatched package previews and does not submit a confirmation', async () => {
    respond = (path) => path.endsWith('/preview') ? json({ ...preview, revision: 'changed' }) : undefined
    await mount()
    await click(find('安装'))
    expect(dialog()).toBeNull()
    expect(view.host.querySelector('[role="alert"]')).not.toBeNull()
    expect(calls.some(({ path }) => path.endsWith('/install'))).toBe(false)
  })

  it('keeps locally installed or delisted plugins visible when absent from the index', async () => {
    respond = (path) => path === '/v1/runtime/plugins' ? json({ ...report, disabled: ['demo.retired'] }) : undefined
    await mount()
    await click(find('已安装'))
    expect(view.text()).toContain('当前目录未收录')
    expect(view.text()).toContain('demo.retired')
    expect(view.host.querySelector('#plugin-install-path')).not.toBeNull()
  })

  it('keeps a ZIP URL alive until the browser can start the download', async () => {
    const revoke = vi.fn()
    const link = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      expect(this.isConnected).toBe(true)
      expect(this.download).toBe('demo.tools-2.0.0.zip')
    })
    try {
      await mount()
      await click(find('查看详情'))
      respond = (path) => path.includes('/download?') ? new Response('ZIP') : undefined
      vi.stubGlobal('URL', class extends URL {
        static createObjectURL() { return 'blob:test' }
        static revokeObjectURL = revoke
      })
      await click(find('下载 ZIP'))
      expect(link).toHaveBeenCalledOnce()
      expect(revoke).not.toHaveBeenCalled()
      expect(document.querySelector('[download]')).toBeNull()
      expect(view.text()).toContain('demo.tools-2.0.0.zip')
    } finally {
      link.mockRestore()
    }
  })

  it('opens an installed page only from host-registered contributions', async () => {
    respond = (path) => {
      if (path === root) return json({ ...catalog, plugins: [{ ...plugin, installed_version: '2.0.0' }] })
      if (path === '/v1/runtime/plugins') return json({ ...report, plugins: [{ ...plugin, pages: ['demo.tools.home'], panels: [], tools: [] }] })
      if (path === '/v1/runtime/capabilities') return json({
        capabilities: ['ui_page'], catalog: { pages: [{
          id: 'demo.tools.home', title: 'Home', route: '/apps/main', bundle: 'index.html', required_caps: [], placement: 'primary_nav'
        }], panels: [] }
      })
    }
    await mount()
    await click(find('打开'))
    expect(useViewStore.getState().appPageId).toBe('demo.tools.home')
  })
})
