// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '../../shared/api/client'
import type { PluginAppView } from '../../shared/contracts'
import { installBrowserStubs } from '../../shared/testing/react-harness'
import { connectApp } from './bridge'
import { exportFile, exportName, privateStorage, textBytes } from './local-actions'
import * as api from './api/apps-api'

vi.mock('./api/apps-api', () => ({
  checkApp: vi.fn(),
  cancelReads: vi.fn(),
  readSource: vi.fn(),
  runAction: vi.fn(),
  watchAction: vi.fn(),
  cancelAction: vi.fn()
}))

function bridge(permissions: string[]) {
  const controller = new AbortController()
  const view: PluginAppView = {
    permissions, plugin_id: 'registered', instance: 'session', actions: ['discover'], html: ''
  }
  const ui = {
    t: (key: string, params?: Record<string, string | number>) => key + JSON.stringify(params ?? {}),
    ask: vi.fn(async () => true),
    onInactive: vi.fn(), onRunning: vi.fn(), onReady: vi.fn(), onError: vi.fn()
  }
  const postMessage = vi.fn()
  const close = vi.fn()
  const port = { postMessage, close } as unknown as MessagePort
  const cancel = connectApp({ ui, view, page: 'home', signal: controller.signal, port })
  let id = 0
  async function call(method: string, args: unknown) {
    await port.onmessage!(new MessageEvent('message', { data: { id: ++id, method, args } }))
    return postMessage.mock.lastCall?.[0]
  }
  return { ui, controller, call, close, postMessage, cancel }
}

beforeEach(() => {
  installBrowserStubs()
  vi.resetAllMocks()
})

describe('isolated SDK bridge', () => {
  it('rejects undeclared operations and unknown actions before asking the user', async () => {
    const { call, ui } = bridge(['agent.run'])
    for (const [method, args] of [
      ['storage.get', { key: 'a' }], ['inspectUrl', { url: 'https://example.com' }],
      ['agent.run', { action: 'other' }], ['runtime.settings', {}], ['cancel', { job: 4 }]
    ] as const) {
      expect(await call(method, args)).toMatchObject({ code: 'denied' })
    }
    expect(ui.ask).not.toHaveBeenCalled()
    expect(api.runAction).not.toHaveBeenCalled()
    expect(api.readSource).not.toHaveBeenCalled()
  })

  it.each([
    ['UTF-8 bytes', '测'.repeat(2727)],
    ['UTF-16 code units', 'a'.repeat(4085)]
  ])('checks serialized agent input in %s before authorization', async (_, text) => {
    const { call, ui } = bridge(['agent.run'])
    // The JSON object itself contributes 11 bytes and 11 UTF-16 code units.
    const run = (value: string) => call('agent.run', { action: 'discover', input: { text: value } })
    ui.ask.mockResolvedValue(false)
    expect(await run(text + 'a')).toMatchObject({
      code: 'invalid', error: ui.t('apps.inputTooLong')
    })
    expect(ui.ask).not.toHaveBeenCalled()
    expect(await run(text)).toMatchObject({ code: 'denied' })
    expect(ui.ask).toHaveBeenCalledOnce()
    expect(api.runAction).not.toHaveBeenCalled()
  })

  it('requires confirmation of the exact action/input and never forwards an iframe session or task ID', async () => {
    const { call, ui, postMessage } = bridge(['agent.run'])
    const args = { action: 'discover', input: { query: 'test' }, instance: 'fake', task_id: 'fake' }
    ui.ask.mockResolvedValueOnce(false)
    expect(await call('agent.run', args)).toMatchObject({ code: 'denied' })
    expect(api.runAction).not.toHaveBeenCalled()
    vi.mocked(api.runAction).mockResolvedValue({ task_id: 'internal', phase: 'searching', sources: [] })
    vi.mocked(api.watchAction).mockImplementation(async (_page, _instance, task, _signal, progress) => {
      progress(task.phase)
      return { ...task, phase: 'completed', text: 'answer' }
    })
    expect(await call('agent.run', args)).toEqual({ id: 2, value: { text: 'answer', sources: [] } })
    expect(ui.ask).toHaveBeenCalledWith(expect.any(String), expect.stringContaining('test'))
    expect(api.runAction).toHaveBeenCalledWith('home', {
      action: 'discover', input: { query: 'test' }, instance: 'session'
    }, expect.any(AbortSignal))
    expect(postMessage).toHaveBeenCalledWith({ id: 2, phase: 'searching' })
    expect(JSON.stringify(postMessage.mock.calls)).not.toMatch(/internal|session/)
  })

  it('cancels only the outstanding request and closes its port on disposal', async () => {
    const { controller, call, close, cancel, postMessage } = bridge(['agent.run'])
    vi.mocked(api.runAction).mockResolvedValue({ task_id: 'internal', phase: 'searching', sources: [] })
    vi.mocked(api.watchAction).mockImplementation(async (_page, _instance, task, signal) => {
      await new Promise((resolve) => signal.addEventListener('abort', resolve))
      return { ...task, phase: 'cancelled' }
    })
    const running = call('agent.run', { action: 'discover' })
    await vi.waitFor(() => expect(api.watchAction).toHaveBeenCalled())
    expect(await call('cancel', { job: 'internal' })).toMatchObject({ code: 'denied' })
    expect(api.cancelAction).not.toHaveBeenCalled()
    await cancel()
    expect(api.cancelAction).toHaveBeenCalledWith('home', 'session', 'internal')
    controller.abort()
    await running
    expect(close).toHaveBeenCalledOnce()
    expect(postMessage).toHaveBeenCalledOnce()
  })

  it('distinguishes source handles from URLs and requires exact HTTPS authorization', async () => {
    const { call, ui } = bridge(['network.readPublicSources'])
    await call('inspect', { ref: 'opaque', url: 'https://unused.example/' })
    expect(api.readSource).toHaveBeenCalledWith('home', {
      source_ref: 'opaque', instance: 'session'
    }, expect.any(AbortSignal))
    for (const url of ['file:///x', 'http://example.org', 'https://a@host/', 'https://a:8080/']) {
      expect(await call('inspectUrl', { url })).toMatchObject({ code: 'invalid' })
    }
    expect(ui.ask).not.toHaveBeenCalled()
    ui.ask.mockResolvedValueOnce(false)
    await call('inspectUrl', { url: 'https://example.org/path' })
    expect(ui.ask).toHaveBeenCalledWith(expect.any(String), expect.stringContaining('https://example.org/path'))
    expect(api.readSource).toHaveBeenCalledTimes(1)
  })

  it('grants the displayed fallback once, only with both permissions', async () => {
    const fallbackUrl = 'https://example.org/list.txt'
    const args = { action: 'discover', input: { query: 'test' }, fallbackUrl }
    const unauthorized = bridge(['agent.run'])
    expect(await unauthorized.call('agent.run', args)).toMatchObject({ code: 'denied' })
    const { call, ui } = bridge(['agent.run', 'network.readPublicSources'])
    const task = { task_id: 'internal', phase: 'completed', sources: [] }
    vi.mocked(api.runAction).mockResolvedValue(task)
    vi.mocked(api.watchAction).mockResolvedValue(task)
    await call('agent.run', args)
    expect(ui.ask).toHaveBeenCalledWith(expect.any(String), expect.stringContaining(fallbackUrl))
    await call('inspectUrl', { url: fallbackUrl })
    expect(ui.ask).toHaveBeenCalledTimes(1)
    await call('inspectUrl', { url: fallbackUrl })
    expect(ui.ask).toHaveBeenCalledTimes(2)
    await call('cancelReads', {})
    expect(api.cancelReads).toHaveBeenCalledWith('home', 'session')
  })

  it('honors revocation before a local operation even if the page is still visible', async () => {
    const { call, ui } = bridge(['storage.private'])
    vi.mocked(api.checkApp).mockRejectedValueOnce(new ApiError({
      status: 404, code: 'not_found', message: 'revoked', detail: 'app_inactive'
    }))
    await call('storage.set', { key: 'setting', value: 'should not be stored' })
    expect(ui.onInactive).toHaveBeenCalledOnce()
    expect(localStorage.length).toBe(0)
  })
})

describe('host-owned storage and export', () => {
  it('isolates preference buckets by plugin and page, even for unusual string keys', () => {
    privateStorage('x', 'y.z', '__proto__', true, 'own')
    expect(privateStorage('x', 'y.z', '__proto__', false, null)).toBe('own')
    expect(privateStorage('x.y', 'z', '__proto__', false, null)).toBeNull()
    expect(() => privateStorage('x', 'y.z', 'key', true, 'a'.repeat(65536))).toThrow()
    expect(privateStorage('x', 'y.z', 'key', false, null)).toBeNull()
  })

  it('rejects paths, Windows devices, alternate streams, disguised executables and oversize text', () => {
    for (const bad of ['../x.txt', 'd:\\x.yml', 'CON.txt', 'x:y.yaml', 'x.yml.exe', 'x\u202e.txt', 'x..txt']) {
      expect(() => exportName(bad)).toThrow()
    }
    expect(exportName('示例-1.yaml')).toBe('示例-1.yaml')
    expect(() => textBytes('测'.repeat(700000))).toThrow()
  })

  it('rechecks authorisation after the native folder picker returns', async () => {
    const invoke = vi.fn(async () => 'D:/picked')
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke })
    try {
      const name = exportName('sample.yaml')
      expect(name).toMatch(/^sample-[a-f0-9-]+\.yaml$/)
      await expect(exportFile(name, textBytes('test'), async () => { throw new Error('revoked') })).rejects.toThrow()
      expect(invoke).toHaveBeenCalledTimes(1)
      expect(invoke).toHaveBeenCalledWith('pick_folder')
    } finally {
      vi.unstubAllGlobals()
    }
  })
})
