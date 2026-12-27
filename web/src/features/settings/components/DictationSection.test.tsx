// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import { DictationSection } from './DictationSection'
import { clearDictationSettings, desktopDictation, getDictationSettings, saveDictationSettings } from '../../../shared/desktop'

const BASE = 'http://127.0.0.1:8000/v1'
const saved = { baseUrl: BASE, model: 'example-1', hasApiKey: true }

describe('desktop dictation settings', () => {
  let harness: ReactHarness
  const invoke = vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>()
  const input = (id: string) => harness.host.querySelector<HTMLInputElement>(`#dictation-${id}`)!
  const save = () => harness.host.querySelector<HTMLButtonElement>('button[type=submit]')!
  const click = async (button: HTMLElement) => { await act(async () => { button.click() }) }
  const change = async (id: string, value: string) => {
    const node = input(id)
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(node, value)
      node.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }
  const load = async (settings: typeof saved | null = saved) => {
    invoke.mockResolvedValueOnce(true).mockResolvedValueOnce(settings)
    harness = await mountWithProviders(<DictationSection />)
    expect(invoke).toHaveBeenCalledWith('dictation_settings')
  }

  beforeEach(() => {
    installBrowserStubs()
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke })
    invoke.mockReset()
  })

  afterEach(async () => {
    await harness?.unmount()
    vi.unstubAllGlobals()
  })

  it('passes protected runtime authorization only to requests that access the provider store', async () => {
    localStorage.setItem('ark_token', 'test-runtime-token')
    try {
      await getDictationSettings()
      await saveDictationSettings(BASE, 'asr', 'service-test-key')
      await desktopDictation.start('test-session')
      await desktopDictation.stop('test-session', true)
      await clearDictationSettings()
      const runtimeToken = 'test-runtime-token'
      expect(invoke.mock.calls).toEqual([
        ['dictation_settings', { runtimeToken }],
        ['dictation_save_settings', { baseUrl: BASE, model: 'asr', apiKey: 'service-test-key', runtimeToken }],
        ['dictation_start', { sessionId: 'test-session', runtimeToken }],
        ['dictation_stop', { sessionId: 'test-session', cancel: true }],
        ['dictation_clear_settings', { runtimeToken }]
      ])
    } finally {
      localStorage.removeItem('ark_token')
    }
  })

  it('explains desktop availability without invoking the bridge in a browser', async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', undefined)
    harness = await mountWithProviders(<DictationSection />)
    expect(harness.text()).toContain('桌面')
    expect(harness.host.querySelector('form')).toBeNull()
    expect(invoke).not.toHaveBeenCalled()
  })

  it('does not imply a system default if reading settings failed on an old shell', async () => {
    invoke.mockResolvedValueOnce(true).mockRejectedValueOnce('unknown command')
    harness = await mountWithProviders(<DictationSection />)
    expect(harness.text()).toContain('语音输入设置')
    expect(harness.text()).not.toContain('unknown command')
    expect(harness.host.querySelector('form')).toBeNull()
  })

  it('shows the default, privacy notice and URL rules, then saves without a key', async () => {
    await load(null)
    expect(harness.text()).toContain('系统默认')
    expect(harness.text()).toContain('/audio/transcriptions')
    expect(harness.text()).toContain('HTTPS')
    expect(harness.text()).toContain('录音结束后')
    expect(harness.text()).toContain('明文')
    expect(harness.text()).toContain('JSON')
    expect(input('url').placeholder).toBe(BASE)
    expect(save().disabled).toBe(true)
    await change('url', BASE)
    await change('model', saved.model)
    invoke.mockResolvedValueOnce({ ...saved, hasApiKey: false })
    await click(save())
    expect(invoke).toHaveBeenLastCalledWith('dictation_save_settings', { baseUrl: BASE, model: saved.model, apiKey: '' })
    expect(harness.text()).toContain('当前使用自定义服务')
    expect(harness.host.querySelector('input[type=checkbox]')).toBeNull()
  })

  it('uses a write-only password input and null only when keeping the existing key on this address', async () => {
    await load()
    expect(input('key').type).toBe('password')
    expect(input('key').value).toBe('')
    await change('model', 'example-2')
    invoke.mockResolvedValueOnce({ ...saved, model: 'example-2' })
    await click(save())
    expect(invoke).toHaveBeenLastCalledWith('dictation_save_settings', { baseUrl: BASE, model: 'example-2', apiKey: null })
    await change('key', 'draft-key')
    await change('url', 'https://other.example/v1')
    expect(input('key').value).toBe('')
    expect(save().disabled).toBe(true)
    expect(harness.text()).toContain('重新输入')
    await change('key', 'only-for-new-host')
    invoke.mockResolvedValueOnce({ ...saved, baseUrl: 'https://other.example/v1', model: 'example-2' })
    await click(save())
    expect(invoke).toHaveBeenLastCalledWith('dictation_save_settings', {
      baseUrl: 'https://other.example/v1', model: 'example-2', apiKey: 'only-for-new-host'
    })
    expect(input('key').value).toBe('')
    expect(harness.host.innerHTML).not.toContain('only-for-new-host')
    for (let i = 0; i < localStorage.length; i++) {
      expect(localStorage.getItem(localStorage.key(i)!)).not.toContain('only-for-new-host')
    }
  })

  it('requires explicit key removal to switch to a new host without credentials', async () => {
    await load()
    const baseUrl = 'https://other.example/v1'
    await change('url', baseUrl)
    expect(save().disabled).toBe(true)
    await click(harness.host.querySelector<HTMLInputElement>('input[type=checkbox]')!)
    expect(input('key').disabled).toBe(true)
    invoke.mockResolvedValueOnce({ ...saved, baseUrl, hasApiKey: false })
    await click(save())
    expect(invoke).toHaveBeenLastCalledWith('dictation_save_settings', { baseUrl, model: saved.model, apiKey: '' })
  })

  it('never treats whitespace as a request to remove the saved key', async () => {
    await load()
    await change('key', '   ')
    await click(save())
    expect(invoke.mock.calls.some(([command]) => command === 'dictation_save_settings')).toBe(false)
    expect(harness.host.querySelector('.ark-settings__notice--error')?.textContent).toContain('API Key')
  })

  it('confirms removal before returning to the system recognizer', async () => {
    await load()
    await click(harness.host.querySelector<HTMLButtonElement>('.ark-btn--danger')!)
    expect(invoke).not.toHaveBeenCalledWith('dictation_clear_settings')
    await click(harness.host.querySelector<HTMLButtonElement>('[role=dialog] .ark-btn--danger')!)
    expect(invoke).toHaveBeenCalledWith('dictation_clear_settings')
    expect(input('url').value).toBe('')
    expect(input('model').value).toBe('')
    expect(harness.text()).toContain('系统默认')
  })

  it.each([
    ['invalid_url', '地址'], ['invalid_model', '模型'], ['invalid_key', 'API Key'], ['key_required', '重新输入'],
    ['settings_unavailable', '语音输入设置'], ['private response content', '语音输入设置']
  ])('localizes %s without exposing response content', async (error, hint) => {
    await load()
    await change('key', 'private-key')
    invoke.mockRejectedValueOnce(error)
    await click(save())
    expect(harness.host.querySelector('.ark-settings__notice--error')?.textContent).toContain(hint)
    expect(harness.host.innerHTML).not.toContain(error)
    expect(input('key').value).toBe('')
    expect(harness.text()).toContain('当前使用自定义服务')
  })
})
