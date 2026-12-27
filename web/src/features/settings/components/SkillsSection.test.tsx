// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import type { RuntimeConfigView, SkillDiagnostics } from '../../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import { isDesktopShell, pickFolder } from '../../../shared/desktop'
import type { SettingsApi } from '../hooks/use-settings'
import { SkillsSection } from './SkillsSection'

vi.mock('../api/skills-api', () => ({ listSkills: vi.fn() }))
vi.mock('../../../shared/desktop', () => ({ isDesktopShell: vi.fn(), pickFolder: vi.fn() }))

import { listSkills } from '../api/skills-api'

const listMock = vi.mocked(listSkills)

function config(): RuntimeConfigView {
  return {
    version: 1,
    port: 18790,
    data_dir: '/tmp/ark',
    log_level: 'info',
    default_autonomy: 'workspace_write',
    subagents: { enabled: true, max_concurrency: 2, auto_continue: false, default_background: true },
    skills: { enabled: true, extra_dirs: ['/tmp/skills-a'] },
    schedules: { enabled: true },
    im: { enabled: false },
    tuning: {
      max_rounds: 40,
      max_tokens: 1_000_000,
      max_tool_calls: 200,
      max_identical_calls: 3,
      keep_recent_messages: 20,
      chunk_buffer: 64,
      sse_heartbeat_secs: 15,
      sse_idle_timeout_secs: 300,
      model_phase_timeout_secs: 0,
      tool_storm_window_size: 0,
      max_parallel_tool_calls: 0
    }
  }
}

function settingsApi(overrides: Partial<SettingsApi> = {}): SettingsApi {
  return {
    config: config(),
    status: 'ready',
    error: null,
    saving: null,
    refresh: vi.fn(async () => undefined),
    save: vi.fn(async () => ({ ok: true as const, value: { result: 'applied' as const, version: 2, changed: [] } })),
    ...overrides
  }
}

function snapshot(roots: string[] = ['/root', '/tmp/skills-a']): SkillDiagnostics {
  return {
    enabled: true, roots,
    skills: [{
      id: 'never-render', name: 'hidden skill', root: '/hidden', entry_path: '/hidden/SKILL.md',
      version: '1', priority: 5, source: 'base', legacy: false
    }],
    validation_errors: [{ root: '/hidden', message: 'private validation details' }]
  }
}

describe('SkillsSection scan directories', () => {
  let harness: ReactHarness
  let settings: SettingsApi

  const mount = async () => {
    harness = await mountWithProviders(<SkillsSection settings={settings} />)
    await settle()
  }

  const click = async (name: string) => {
    const control = [...harness.host.querySelectorAll('button')].find((node) =>
      node.getAttribute('aria-label') === name || node.textContent === name
    )
    expect(control, name).toBeDefined()
    await act(async () => { control!.click() })
    await settle()
  }

  const input = () => harness.host.querySelector<HTMLInputElement>('#skills-directory')!
  const enter = async (path: string) => {
    expect(input()).not.toBeNull()
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(input(), path)
      input().dispatchEvent(new Event('input', { bubbles: true }))
    })
  }

  beforeEach(() => {
    installBrowserStubs()
    settings = settingsApi()
    listMock.mockReset().mockResolvedValue(snapshot())
    vi.mocked(isDesktopShell).mockReturnValue(false)
    vi.mocked(pickFolder).mockReset()
  })

  afterEach(async () => { await harness?.unmount() })

  it('shows only actual directories, even when skills or diagnostic details exist', async () => {
    listMock.mockResolvedValue(snapshot(['/root', '/root/', '/workspace/skills']))
    await mount()
    expect([...harness.host.querySelectorAll('code')].map((node) => node.textContent)).toEqual(['/root', '/workspace/skills'])
    expect(harness.text()).not.toMatch(/hidden|never-render|private validation|\/tmp\/skills-a/)
    expect(harness.text()).toContain('不会删除')
    expect(harness.host.querySelector('textarea')).toBeNull()
    expect(harness.text()).not.toContain('选择目录')
  })

  it('adds one manual path, then refreshes the runtime directory list', async () => {
    await mount()
    listMock.mockResolvedValue(snapshot(['/root', '/tmp/skills-a', '/other/skills-a']))
    await enter('  /other/skills-a  ')
    await click('添加')
    expect(settings.save).toHaveBeenCalledWith({
      skills: { enabled: true, extra_dirs: ['/tmp/skills-a', '/other/skills-a'] }
    }, 'skills')
    expect(listMock).toHaveBeenCalledTimes(2)
    expect(harness.text()).toContain('/other/skills-a')
    expect(input().value).toBe('')
  })

  it('removes a custom root using the server alias and preserves existing exclusions', async () => {
    settings.config!.skills = { enabled: true, extra_dirs: ['~/personal', '/team'], excluded_dirs: ['/skip'] }
    listMock.mockResolvedValue({
      ...snapshot(['C:/Users/Owner/personal', '/team']), root_aliases: { '~/personal': 'C:\\Users\\Owner\\personal' }
    })
    await mount()
    await click('移除 C:/Users/Owner/personal')
    expect(settings.save).toHaveBeenCalledWith({
      skills: { enabled: true, extra_dirs: ['/team'], excluded_dirs: ['/skip'] }
    }, 'skills')
  })

  it('can exclude and restore default directories without altering extra roots', async () => {
    await mount()
    listMock.mockResolvedValue(snapshot(['/tmp/skills-a']))
    await click('移除 /root')
    expect(settings.save).toHaveBeenLastCalledWith({
      skills: { enabled: true, extra_dirs: ['/tmp/skills-a'], excluded_dirs: ['/root'] }
    }, 'skills')
    await click('恢复默认目录')
    expect(settings.save).toHaveBeenLastCalledWith({
      skills: { enabled: true, extra_dirs: ['/tmp/skills-a'], excluded_dirs: [] }
    }, 'skills')
  })

  it('restores an excluded Windows path instead of adding it as an extra directory', async () => {
    settings.config!.skills.excluded_dirs = ['D:/Skills', '/other']
    vi.mocked(isDesktopShell).mockReturnValue(true)
    vi.mocked(pickFolder).mockResolvedValueOnce(null).mockResolvedValueOnce('d:\\skills\\')
    await mount()
    await click('选择目录')
    expect(settings.save).not.toHaveBeenCalled()
    await click('选择目录')
    expect(settings.save).toHaveBeenCalledWith({
      skills: { enabled: true, extra_dirs: ['/tmp/skills-a'], excluded_dirs: ['/other'] }
    }, 'skills')
  })

  it('rejects duplicate roots across Windows separators, case and extended-length paths', async () => {
    listMock.mockResolvedValue(snapshot(['\\\\?\\D:\\Tools\\Skills']))
    await mount()
    await enter('d:/tools/skills/')
    await click('添加')
    expect(settings.save).not.toHaveBeenCalled()
    expect(harness.text()).toContain('已在扫描列表')
  })

  it('preserves both lists when toggling discovery and keeps rejected settings intact', async () => {
    settings.config!.skills.excluded_dirs = ['/root-a']
    settings.save = vi.fn(async () => ({
      ok: true as const,
      value: { result: 'rejected' as const, reason: 'too many roots', restart_required: [], version: 2, changed: [] }
    }))
    await mount()
    const box = harness.host.querySelector<HTMLInputElement>('input[type="checkbox"]')!
    await act(async () => { box.click() })
    await settle()
    expect(settings.save).toHaveBeenCalledWith({
      skills: { enabled: false, extra_dirs: ['/tmp/skills-a'], excluded_dirs: ['/root-a'] }
    }, 'skills')
    expect(box.checked).toBe(true)
    expect(harness.text()).toContain('too many roots')
    expect(listMock).toHaveBeenCalledTimes(1)
  })

  it('allows re-enabling when discovery is off and no roots were returned', async () => {
    settings.config!.skills.enabled = false
    listMock.mockResolvedValue({ ...snapshot([]), enabled: false })
    await mount()
    const box = harness.host.querySelector<HTMLInputElement>('input[type="checkbox"]')!
    expect(box.checked).toBe(false)
    await act(async () => { box.click() })
    expect(settings.save).toHaveBeenCalledWith({ skills: { enabled: true, extra_dirs: ['/tmp/skills-a'] } }, 'skills')
    expect(listMock).toHaveBeenCalledTimes(2)
  })

  it('preserves input when the extra directory limit is reached', async () => {
    settings.config!.skills.extra_dirs = Array.from({ length: 16 }, (_, i) => '/skills/' + i)
    await mount()
    await enter('/too-many')
    await click('添加')
    expect(settings.save).not.toHaveBeenCalled()
    expect(input().value).toBe('/too-many')
    expect(harness.text()).toContain('16')
  })
})
