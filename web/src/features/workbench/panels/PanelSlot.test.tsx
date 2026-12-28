// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '../../../shared/api/client'
import { getCapabilities as get } from '../../runtime/api/capabilities'
import type { CapabilitiesResponse } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { useLayoutStore } from '../../shell'
import { PanelSlot } from './PanelSlot'

vi.mock('../../runtime/api/capabilities', () => ({ getCapabilities: vi.fn() }))

type Entry = CapabilitiesResponse['catalog']['panels'][number]
function panel(id: string, slot: Entry['slot'] = 'right', required_caps: Entry['panel']['required_caps'] = []): Entry {
  return { slot, panel: { slot, id: 'ark.builtin.code.' + id, title: 'external title', required_caps } }
}

function catalog(...panels: Entry[]): CapabilitiesResponse {
  return { version: 1n, capabilities: ['ui_panel'], catalog: { panels, pages: [] } }
}

describe('trusted Code panel catalog', () => {
  let view: ReactHarness
  beforeEach(() => {
    installBrowserStubs()
    vi.mocked(get).mockReset()
    useLayoutStore.setState({ activePanel: 'changes', rightCollapsed: false })
  })
  afterEach(async () => { await view?.unmount() })

  function labels(): string[] {
    return Array.from(view.host.querySelectorAll('[role=tab]'), (tab) => tab.textContent ?? '')
  }

  it('follows host order, checks capabilities, rejects duplicate and unknown bundles and falls back on removal', async () => {
    vi.mocked(get).mockResolvedValueOnce(catalog(
      panel('file'), panel('untrusted'), panel('terminal', 'right', ['tool']), panel('file'), panel('changes')
    ))
    view = await mountWithProviders(<PanelSlot />)
    expect(labels()).toEqual(['文件', '变更'])
    expect(view.text()).not.toContain('external title')
    expect(view.host.querySelector('[aria-selected=true]')?.textContent).toBe('变更')
    vi.mocked(get).mockResolvedValueOnce(catalog(panel('plan'), panel('file')))
    await act(async () => { window.dispatchEvent(new Event('focus')) })
    await settle()
    expect(labels()).toEqual(['计划', '文件'])
    expect(view.host.querySelector('[aria-selected=true]')?.textContent).toBe('计划')
  })

  it('does not restore absent panels for an authoritative empty catalog', async () => {
    vi.mocked(get).mockResolvedValueOnce(catalog())
    view = await mountWithProviders(<PanelSlot />)
    expect(labels()).toEqual([])
    expect(view.text()).toContain('暂无可用面板')
  })

  it('keeps resident panels on a temporary transport failure but honors revocation', async () => {
    vi.mocked(get).mockResolvedValueOnce(catalog(panel('plan')))
      .mockRejectedValueOnce(new TypeError('offline'))
      .mockRejectedValueOnce(new ApiError({ code: 'runtime_unavailable', status: 503, message: 'temporary' }))
      .mockResolvedValueOnce(catalog())
    view = await mountWithProviders(<PanelSlot />)
    const plan = view.host.querySelector('.ark-panelslot__body > div')
    expect(plan).not.toBeNull()
    for (const problem of ['offline', 'temporary']) {
      await act(async () => { window.dispatchEvent(new Event('focus')) })
      expect(view.text()).toContain(problem)
      expect(view.host.querySelector('.ark-panelslot__body > div')).toBe(plan)
      expect(labels()).toEqual(['计划'])
    }
    await act(async () => { window.dispatchEvent(new Event('focus')) })
    expect(labels()).toEqual([])
    expect(plan?.isConnected).toBe(false)
  })

  it('keeps the five resident tabs with a legacy bottom layout or a missing endpoint', async () => {
    vi.mocked(get).mockResolvedValueOnce(catalog(
      panel('changes'), panel('file'), panel('plan', 'bottom'), panel('terminal', 'bottom')
    )).mockRejectedValueOnce(new ApiError({ code: 'not_found', status: 404, message: 'old' }))
    view = await mountWithProviders(<PanelSlot />)
    expect(labels()).toEqual(['变更', '计划', '子代理', '文件', '终端'])
    await act(async () => { window.dispatchEvent(new Event('focus')) })
    await settle()
    expect(get).toHaveBeenCalledTimes(2)
    expect(labels()).toEqual(['变更', '计划', '子代理', '文件', '终端'])
  })

  it('ignores a slow earlier capability response after a newer refresh', async () => {
    let finish!: (value: CapabilitiesResponse) => void
    vi.mocked(get).mockReturnValueOnce(new Promise((resolve) => { finish = resolve }))
      .mockResolvedValueOnce(catalog(panel('subagents')))
    view = await mountWithProviders(<PanelSlot />)
    await act(async () => { window.dispatchEvent(new Event('focus')) })
    await act(async () => finish(catalog(panel('file'))))
    expect(labels()).toEqual(['子代理'])
  })
})
