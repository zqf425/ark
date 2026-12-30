// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '../../../shared/api/client'
import type { PageSpec, PluginHostReport, PluginUpgradePreview } from '../../../shared/contracts'
import { isDesktopShell, pickFolder } from '../../../shared/desktop'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { refreshCapabilities, useCapabilities } from '../../runtime'
import { useViewStore } from '../../shell'
import * as api from '../api/runtime-plugins-api'
import { PluginsSection } from './PluginsSection'

vi.mock('../api/runtime-plugins-api')
vi.mock('../../runtime', () => ({ refreshCapabilities: vi.fn(), useCapabilities: vi.fn() }))
vi.mock('../../../shared/desktop', () => ({ isDesktopShell: vi.fn(), pickFolder: vi.fn() }))

const page: PageSpec = {
  id: 'test.app.home', route: '/apps/home', bundle: 'ui/index.html',
  title: '演示', title_en: 'Demo', placement: 'primary_nav', required_caps: ['ui_page']
}
const host: PluginHostReport = {
  plugins: [{
    id: 'test.app', version: '1.0.1', kind: 'ui_page', capabilities: ['ui_page'],
    pages: [page.id, 'removed'], tools: [], panels: [], hook_points: []
  }],
  disabled: ['other.app'], failed: [], skipped: [], diagnostics: [], hook_audit: [], http_denials: []
}
const preview: PluginUpgradePreview = {
  plugin_id: 'test.app', current_version: '1.0.1', target_version: '1.1.0', kind: 'upgrade',
  added_permissions: ['agent.run', 'agent.tool:discover:web_search', 'provision.commands'],
  removed_permissions: ['storage.private'], disabled: false, ticket: 'reviewed'
}
const inactive = { ...host, plugins: [] }

describe('plugin management', () => {
  let view: ReactHarness
  const dialog = () => view.host.querySelector<HTMLElement>('[role="dialog"]')!
  const checkboxes = () => dialog().querySelectorAll<HTMLInputElement>('input[type=checkbox]')
  function button(text: string, container: HTMLElement = view.host) {
    const item = [...container.querySelectorAll('button')].find((node) => node.textContent?.trim() === text)
    expect(item, text).toBeDefined()
    return item!
  }
  async function click(item: HTMLElement) {
    await act(async () => { item.click() })
    await settle()
  }
  async function enter(id: string, value: string) {
    const field = view.host.querySelector<HTMLInputElement>(id)!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value)
      field.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }
  async function mount() {
    view = await mountWithProviders(<PluginsSection />)
    await settle()
    await click(button('已安装'))
  }

  async function review(next = preview) {
    vi.mocked(api.previewPluginUpgrade).mockResolvedValueOnce(next)
    await click(button('升级'))
    await enter('#plugin-upgrade-path', '  D:/new  ')
    await click(button('检查新包', dialog()))
  }

  beforeEach(() => {
    installBrowserStubs()
    vi.resetAllMocks()
    useViewStore.setState({ view: 'settings', appPageId: null })
    vi.mocked(api.getPluginsReport).mockResolvedValue(host)
    vi.mocked(api.getToolsReport).mockResolvedValue({ version: 1, tools: [], names: [] })
    vi.mocked(api.upgradePlugin).mockResolvedValue(host)
    vi.mocked(api.uninstallPlugin).mockResolvedValue(inactive)
    vi.mocked(useCapabilities).mockReturnValue({
      data: { version: 1n, catalog: { pages: [page, { ...page, id: 'foreign', title: '其他' }], panels: [] }, capabilities: ['ui_page'] },
      error: null, legacy: false
    })
  })
  afterEach(async () => { await view?.unmount() })

  it('opens only a visible page contributed by the selected plugin', async () => {
    await mount()
    expect(view.text()).not.toContain('打开 其他')
    expect(view.text()).not.toContain('打开 removed')
    await click(button('打开 演示'))
    expect(useViewStore.getState()).toMatchObject({ view: 'app', appPageId: 'test.app.home' })
  })

  it('previews current and target versions and waits for explicit permission acceptance', async () => {
    await mount()
    await review()
    expect(api.previewPluginUpgrade).toHaveBeenCalledWith('test.app', 'D:/new', expect.any(AbortSignal))
    expect(dialog().textContent).toMatch(/1\.0\.1.*1\.1\.0.*agent\.run.*storage\.private/)
    expect(dialog().textContent).toContain('允许 Agent 联网搜索')
    expect(dialog().textContent).toContain('启用时可执行外部命令')
    const confirm = button('确认升级', dialog())
    expect(confirm.disabled).toBe(true)
    expect(api.upgradePlugin).not.toHaveBeenCalled()
    await click(checkboxes()[0]!)
    await click(confirm)
    expect(api.upgradePlugin).toHaveBeenCalledWith('test.app', {
      ticket: 'reviewed', confirm: 'upgrade', accept_permissions: true
    })
    expect(refreshCapabilities).toHaveBeenCalledTimes(2)
    expect(view.text()).toContain('已将 test.app 升级至 1.1.0')
  })

  it('uses the native picker and confirms a same-version reinstall without activation', async () => {
    vi.mocked(api.getPluginsReport).mockResolvedValue(inactive)
    vi.mocked(isDesktopShell).mockReturnValue(true)
    vi.mocked(pickFolder).mockResolvedValue('D:/pkg')
    vi.mocked(api.previewPluginUpgrade).mockResolvedValueOnce({
      ...preview, kind: 'reinstall', plugin_id: 'other.app', disabled: true,
      added_permissions: [], target_version: '1.0.1'
    })
    await mount()
    await click(button('升级'))
    await click(button('选择目录', dialog()))
    await click(button('检查新包', dialog()))
    expect(api.previewPluginUpgrade).toHaveBeenCalledWith('other.app', 'D:/pkg', expect.any(AbortSignal))
    expect(dialog().textContent).toContain('继续保持停用')
    await click(button('确认同版本重装', dialog()))
    expect(api.upgradePlugin).toHaveBeenCalledWith('other.app', {
      ticket: 'reviewed', confirm: 'reinstall', accept_permissions: false
    })
    expect(api.activatePlugin).not.toHaveBeenCalled()
  })

  it('requires both confirmations for downgrade and drops the review on cancellation', async () => {
    await mount()
    const older: PluginUpgradePreview = { ...preview, kind: 'downgrade', target_version: '0.9.0' }
    await review(older)
    await click(checkboxes()[0]!)
    expect(button('确认降级', dialog()).disabled).toBe(true)
    await click(checkboxes()[1]!)
    expect(button('确认降级', dialog()).disabled).toBe(false)
    await click(button('取消', dialog()))
    expect(api.upgradePlugin).not.toHaveBeenCalled()
    await review(older)
    expect(checkboxes()[0]!.checked).toBe(false)
    expect(checkboxes()[1]!.checked).toBe(false)
    await click(checkboxes()[0]!)
    await click(checkboxes()[1]!)
    await click(button('确认降级', dialog()))
    expect(api.upgradePlugin).toHaveBeenCalledWith('test.app', {
      ticket: 'reviewed', confirm: 'downgrade', accept_permissions: true
    })
  })

  it.each([
    ['plugin_upgrade_stale', '预览已失效'],
    ['plugin_upgrade_rolled_back', '已恢复旧版本'],
    ['plugin_upgrade_recovery_required', '自动恢复未完成']
  ])('shows %s and reloads the catalog after a failed mutation', async (detail, copy) => {
    vi.mocked(api.upgradePlugin).mockRejectedValueOnce(new ApiError({ status: 409, code: 'conflict', message: 'error', detail }))
    await mount()
    await review({ ...preview, added_permissions: [] })
    await click(button('确认升级', dialog()))
    expect(view.host.querySelector('[role="alert"]')?.textContent).toContain(copy)
    expect(api.getPluginsReport).toHaveBeenCalledTimes(2)
    expect(refreshCapabilities).toHaveBeenCalledTimes(2)
  })

  it('keeps the entered directory and suggests upgrading when install finds a duplicate', async () => {
    vi.mocked(api.installPlugin).mockRejectedValueOnce(new ApiError({ status: 409, code: 'conflict', message: 'duplicate' }))
    await mount()
    await enter('#plugin-install-path', 'D:/pkg')
    await click(button('安装'))
    expect(view.text()).toContain('选择「升级」')
    expect(view.host.querySelector<HTMLInputElement>('#plugin-install-path')!.value).toBe('D:/pkg')
    expect(api.upgradePlugin).not.toHaveBeenCalled()
  })

  it('retains private preferences by default and on failure or cancellation', async () => {
    const key = 'ark.app.["test.app","old.page"]'
    localStorage.setItem(key, 'keep')
    await mount()
    await click(button('卸载'))
    await click(checkboxes()[0]!)
    await click(button('取消', dialog()))
    expect(api.uninstallPlugin).not.toHaveBeenCalled()
    await click(button('卸载'))
    expect(checkboxes()[0]!.checked).toBe(false)
    await click(button('卸载', dialog()))
    expect(api.uninstallPlugin).toHaveBeenCalledWith('test.app', false)
    expect(localStorage.getItem(key)).toBe('keep')
    vi.mocked(api.uninstallPlugin).mockRejectedValueOnce(new Error('failed'))
    await click(button('卸载'))
    await click(checkboxes()[0]!)
    await click(button('卸载', dialog()))
    expect(localStorage.getItem(key)).toBe('keep')
  })

  it('clears only exact plugin buckets after a successful explicit purge, including retired pages', async () => {
    await mount()
    const own = ['ark.app.["test.app","home"]', 'ark.app.["test.app","old.page"]']
    const unrelated = ['ark.app.["test.app2","home"]', 'ark.app.["test.app","home","extra"]', 'ark.app.{', 'ark_token']
    for (const key of [...own, ...unrelated]) localStorage.setItem(key, 'value')
    await click(button('卸载'))
    await click(checkboxes()[0]!)
    expect(localStorage.getItem(own[0]!)).toBe('value')
    await click(button('卸载', dialog()))
    expect(api.uninstallPlugin).toHaveBeenCalledWith('test.app', true)
    for (const key of own) expect(localStorage.getItem(key)).toBeNull()
    for (const key of unrelated) expect(localStorage.getItem(key)).toBe('value')
  })
})
