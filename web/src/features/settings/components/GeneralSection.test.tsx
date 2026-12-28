// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../../shared/testing/react-harness'
import type { ProviderListResponse, ProviderView, SpeechModelSelection } from '../../../shared/contracts'
import { useProviders } from '../../providers/hooks/use-providers'
import { GeneralSection } from './GeneralSection'

const chat: ProviderView = {
  id: 'chat', label: 'Chat', model: 'chat-model', models: [], base_url: 'https://example.test',
  enabled: true, is_default: true, endpoint_format: 'openai_chat', has_api_key: true
}
const speech: ProviderView = { ...chat, id: 'voice', label: 'Voice', model: '', speech_models: ['speech-a'], is_default: false }

function General(): JSX.Element {
  const providers = useProviders()
  return <GeneralSection providers={providers} settings={{
    config: null, status: 'ready', error: null, saving: null, refresh: vi.fn(), save: vi.fn()
  }} />
}

describe('general settings · independent speech model', () => {
  let harness: ReactHarness
  const speechId = '#settings-default-speech-model'
  const chatId = '#settings-default-provider'
  const button = (selector: string) => harness.host.querySelector<HTMLButtonElement>(selector)
  const click = async (selector: string) => {
    const node = button(selector)
    expect(node, selector).not.toBeNull()
    await act(async () => { node!.click() })
    await settle()
  }
  const requests: RequestInit[] = []
  let list: ProviderListResponse
  let reject: boolean

  beforeEach(() => {
    installBrowserStubs()
    requests.length = 0
    reject = false
    list = { providers: [chat, speech], default_provider_id: 'chat', default_model: 'chat-model' }
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init: RequestInit) => {
      if (init.method === 'POST') {
        requests.push(init)
        if (reject) return Response.json({ code: 'validation_error', message: 'invalid' }, { status: 400 })
        const selected: SpeechModelSelection | null = JSON.parse(String(init.body))
        list = { ...list, default_speech_model: selected ?? undefined }
      }
      return Response.json(list)
    }))
  })

  afterEach(async () => {
    await harness?.unmount()
    vi.unstubAllGlobals()
  })

  it('persists local read-aloud only on the desktop without changing either default model', async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke: vi.fn() })
    const checkbox = () => [...harness.host.querySelectorAll('label.ark-check')]
      .find((label) => label.textContent?.includes('朗读回复'))?.querySelector('input')
    for (const enabled of [false, true, false]) {
      harness = await mountWithProviders(<General />)
      await settle()
      expect(checkbox()?.checked).toBe(enabled)
      expect(button(speechId)?.textContent).toContain('系统听写')
      expect(button(chatId)?.textContent).toContain('Chat / chat-model')
      await act(async () => { checkbox()!.click() })
      expect(checkbox()?.checked).toBe(!enabled)
      await harness.unmount()
    }
    vi.stubGlobal('__TAURI_INTERNALS__', undefined)
    harness = await mountWithProviders(<General />)
    await settle()
    expect(checkbox()).toBeUndefined()
    expect(requests).toHaveLength(0)
  })

  it('posts the selected pair or JSON null and never changes the chat default', async () => {
    harness = await mountWithProviders(<General />)
    await settle()
    expect(button(speechId)?.textContent).toContain('系统听写')
    expect(harness.text()).toContain('发送至')
    await click(speechId)
    await click('.ark-mpm__model[title="speech-a"]')
    expect(requests[0]).toMatchObject({ method: 'POST', body: '{"provider_id":"voice","model":"speech-a"}' })
    expect(button(speechId)?.textContent).toContain('Voice / speech-a')
    expect(button(chatId)?.textContent).toContain('Chat / chat-model')
    await click(speechId)
    await click('.ark-mpm__item--clear')
    expect(requests[1]).toMatchObject({ method: 'POST', body: 'null' })
    expect(button(speechId)?.textContent).toContain('系统听写')
    expect(button(chatId)?.textContent).toContain('Chat / chat-model')
  })

  it('keeps system dictation available without an enabled speech model', async () => {
    list.providers = [chat, { ...speech, enabled: false }]
    harness = await mountWithProviders(<General />)
    await settle()
    expect(harness.text()).toContain('添加语音模型')
    await click(speechId)
    expect(button('.ark-mpm__provider')).toBeNull()
    await click('.ark-mpm__item--clear')
    expect(requests).toHaveLength(0)
  })

  it('hides a speech-only provider from chat and retains the choice on failed reset', async () => {
    list.default_speech_model = { provider_id: 'voice', model: 'speech-a' }
    list.default_provider_id = undefined
    list.default_model = undefined
    list.providers = [speech]
    reject = true
    harness = await mountWithProviders(<General />)
    await settle()
    expect(button(chatId)?.disabled).toBe(true)
    expect(button(speechId)?.textContent).toContain('Voice / speech-a')
    await click(speechId)
    await click('.ark-mpm__item--clear')
    expect(button(speechId)?.textContent).toContain('Voice / speech-a')
    expect(harness.text()).toContain('设置默认语音模型失败')
  })
})
