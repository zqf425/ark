// @vitest-environment jsdom
import { act, StrictMode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { CodeRunDetail, PageSpec } from '../../shared/contracts'
import { installBrowserStubs, mountWithProviders, settle, type ReactHarness } from '../../shared/testing/react-harness'
import { validateWorkspace } from '../workspace'
import { AppHost } from './AppHost'
import { codeRun, openApp } from './api/apps-api'

vi.mock('./api/apps-api', () => ({
  codeRun: vi.fn(), checkApp: vi.fn(), openApp: vi.fn(), closeApp: vi.fn(async () => {})
}))
vi.mock('../workspace', () => ({
  useWorkspaceView: () => ({ active: { path: 'D:/work' }, recent: [] }),
  pickWorkspaceFolder: vi.fn(), validateWorkspace: vi.fn(async () => ({ ok: true, path: 'D:/work' }))
}))

const page: PageSpec = {
  id: 'sample.home', route: '/apps/sample', title: 'Demo', placement: 'primary_nav',
  bundle: 'ui/index.html', required_caps: []
}
const summary = {
  id: 'run1', ticket: 'DEMO-1', stage: 'design', status: 'approval', revision: 5,
  task_index: 0, task_count: 2, fixes: 0, max_fixes: 3, updated_at: '2026-01-02'
}
const detail: CodeRunDetail = {
  summary, thread_id: 't-secret', workspace: 'D:/work', intake: 'Summary', test_command: 'npm test',
  scope: ['src/index.ts'], rebind: false,
  documents: { 'spec.md': 'Requirements', 'design.md': '<img src="https://untrusted.test/">', 'tasks.json': '[]' }
}

let host: ReactHarness
let port: MessagePort
const reply = vi.fn()
const openThread = vi.fn()
async function click(button: HTMLElement) {
  await act(async () => { button.click() })
  await settle()
}

function find(text: string) {
  const el = [...host.host.querySelectorAll('button')].find((node) => node.textContent?.trim() === text)
  expect(el, text).toBeDefined()
  return el!
}

async function enter(selector: string, value: string) {
  const el = host.host.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!
  const prototype = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  await act(async () => {
    Object.getOwnPropertyDescriptor(prototype, 'value')!.set!.call(el, value)
    el.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

async function show(method = 'code.open', args: unknown = { id: 'run1' }) {
  host = await mountWithProviders(<StrictMode><AppHost page={page} onOpenThread={openThread} /></StrictMode>)
  await settle()
  const iframe = host.host.querySelector('iframe')!
  vi.spyOn(iframe.contentWindow!, 'postMessage').mockImplementation(() => {})
  // jsdom may have already emitted the frame's initial load before settle().
  if (!port.onmessage) await act(async () => { iframe.dispatchEvent(new Event('load')) })
  await act(async () => {
    void port.onmessage!(new MessageEvent('message', { data: { type: 'ark:ready' } }))
    void port.onmessage!(new MessageEvent('message', { data: { id: 1, method, args } }))
  })
  await settle()
  expect(host.host.querySelector('[role="dialog"]'), host.text()).not.toBeNull()
  expect(iframe.hidden).toBe(true)
}

beforeEach(() => {
  installBrowserStubs()
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  vi.clearAllMocks()
  vi.mocked(openApp).mockResolvedValue({
    instance: 'private', html: '', permissions: ['code.session'], plugin_id: 'app.sample', actions: []
  })
  vi.mocked(codeRun).mockResolvedValue({ runs: [], detail })
  port = { postMessage: reply, close: vi.fn() } as unknown as MessagePort
  vi.stubGlobal('MessageChannel', class { port1 = port; port2 = {} })
})
afterEach(async () => {
  await host?.unmount()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('trusted code sessions', () => {
  it('requires a user-provided test command and explicit project trust before creating a run', async () => {
    await show('code.create', { ticket: 'DEMO-1', intake: 'Summary' })
    const start = find('授权并启动')
    expect(start.disabled).toBe(true)
    await enter('#code-test-command', 'npm test')
    expect(start.disabled).toBe(true)
    await click(host.host.querySelector('input[type=checkbox]')!)
    await click(start)
    expect(validateWorkspace).toHaveBeenCalledWith('D:/work')
    expect(codeRun).toHaveBeenCalledWith('sample.home', {
      action: 'create', instance: 'private', workspace: 'D:/work', ticket: 'DEMO-1',
      intake: 'Summary', test_command: 'npm test'
    }, expect.any(AbortSignal))
    expect(reply).toHaveBeenCalledWith({ id: 1, value: summary })
  })

  it('renders design as inert text, shows approved paths, and sends a revision-bound approval', async () => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, documents: { 'history/1/design.md': 'obsolete', ...detail.documents }
    } })
    await show()
    expect(host.text()).toContain('src/index.ts')
    expect(host.text()).toContain('untrusted.test')
    expect(host.text()).not.toContain('obsolete')
    expect(host.host.querySelector('img')).toBeNull()
    expect(reply).not.toHaveBeenCalled()
    await click(find('批准设计'))
    expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
      action: 'approve', instance: 'private', id: 'run1', revision: 5
    }, expect.any(AbortSignal))
    await click(find('关闭'))
    expect(reply).toHaveBeenCalledWith({ id: 1, value: summary })
    expect(JSON.stringify(reply.mock.calls)).not.toMatch(/src\/index|untrusted|npm test|t-secret/)
  })

  it('opens the final review by default and leaves old revisions available for inspection', async () => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, stage: 'done', status: 'completed' },
      documents: { 'review.md': 'Final assessment', 'history/1/design.md': 'old', 'verify.md': 'logs' }
    } })
    await show()
    expect(host.text()).toContain('Final assessment')
    expect(host.text()).toContain('history/1/design.md')
  })

  it('requires a reason to request changes and keeps feedback outside the frame', async () => {
    await show()
    expect(find('驳回修改').disabled).toBe(true)
    await enter('textarea', 'Expand testing')
    await click(find('驳回修改'))
    expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
      action: 'revise', instance: 'private', id: 'run1', revision: 5, feedback: 'Expand testing'
    }, expect.any(AbortSignal))
    expect(reply).not.toHaveBeenCalled()
  })

  it.each(['blocked', 'approval'])('requires reauthorization for a changed plugin during %s', async (status) => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, status }, error: 'private error', rebind: true
    } })
    await show()
    expect(host.text()).toContain('private error')
    const resume = find('重新授权并从规格开始')
    expect(resume.disabled).toBe(true)
    await click(host.host.querySelector('input[type=checkbox]')!)
    await click(resume)
    expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
      action: 'resume', instance: 'private', id: 'run1', revision: 5
    }, expect.any(AbortSignal))
    expect(reply).not.toHaveBeenCalled()
  })

  it('asks for missing context before resuming a blocked specification', async () => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, stage: 'spec', status: 'blocked' }, error: 'NEEDS_CONTEXT'
    } })
    await show()
    expect(find('继续执行').disabled).toBe(true)
    await enter('textarea', 'This is a CLI')
    await click(find('继续执行'))
    expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
      action: 'resume', instance: 'private', id: 'run1', revision: 5, feedback: 'This is a CLI'
    }, expect.any(AbortSignal))
  })

  it.each([
    ['blocked', 'zh-CN', '重新运行验证命令', '继续执行', '重复'],
    ['paused', 'en-US', 'Rerun verification command', 'Resume', 'side effects']
  ])('requires fresh consent to retry an unknown test in %s state', async (status, locale, label, resume, warning) => {
    localStorage.setItem('ark.ui.preferences', JSON.stringify({ locale, fontSize: 'medium' }))
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, stage: 'verify', status }, error: 'test outcome unknown'
    } })
    await show()
    expect(host.text()).toContain(warning)
    expect(host.text()).not.toContain(resume)
    const button = find(label)
    expect(button.disabled).toBe(true)
    expect(codeRun).toHaveBeenCalledOnce()
    await click(host.host.querySelector('input[type=checkbox]')!)
    await click(button)
    expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
      action: 'retry_test', instance: 'private', id: 'run1', revision: 5
    }, expect.any(AbortSignal))
    expect(reply).not.toHaveBeenCalled()
  })

  it('requires reauthorization instead of retry for a replaced package', async () => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, status: 'paused' }, error: 'test outcome unknown', rebind: true
    } })
    await show()
    expect(host.text()).not.toContain('重新运行验证命令')
    expect(find('重新授权并从规格开始').disabled).toBe(true)
  })

  it('does not offer retry or resume when the repair budget is exhausted', async () => {
    vi.mocked(codeRun).mockResolvedValueOnce({ runs: [], detail: {
      ...detail, summary: { ...summary, status: 'blocked' }, error: 'repair limit reached'
    } })
    await show()
    expect(host.text()).toContain('修复次数已用尽')
    expect(host.text()).not.toMatch(/重新运行验证命令|继续执行/)
    expect(host.host.querySelector('input[type=checkbox]')).toBeNull()
  })

  it('polls running details and pauses using the bound run ID', async () => {
    const running = { ...detail, summary: { ...summary, status: 'running' } }
    vi.mocked(codeRun).mockResolvedValue({ runs: [], detail: running })
    vi.useFakeTimers()
    try {
      await show()
      await act(async () => { await vi.advanceTimersByTimeAsync(2550) })
      expect(codeRun).toHaveBeenCalledTimes(2)
      await click(find('暂停'))
      expect(codeRun).toHaveBeenLastCalledWith('sample.home', {
        action: 'pause', instance: 'private', id: 'run1'
      }, expect.any(AbortSignal))
    } finally {
      vi.useRealTimers()
    }
  })

  it('allows only the trusted view to navigate to the bound Code thread', async () => {
    await show()
    expect(codeRun).toHaveBeenCalledOnce()
    await click(find('打开 Code 会话'))
    expect(openThread).toHaveBeenCalledWith('t-secret')
    expect(JSON.stringify(reply.mock.calls)).not.toContain('t-secret')
  })
})
