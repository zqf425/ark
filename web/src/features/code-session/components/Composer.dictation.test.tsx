// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import { useCodeSessionStore } from '../state/store'
import { startTurn, steerTurn } from '../api/turns-api'
import { Composer, NEW_TASK_DRAFT_KEY } from './Composer'

vi.mock('../api/turns-api', () => ({ startTurn: vi.fn(), steerTurn: vi.fn(), interruptTurn: vi.fn() }))
vi.mock('./ComposerRuntimeControls', () => ({
  AutonomyPicker: () => null, WorkspacePicker: () => null, ContextRing: () => null, ModelPicker: () => null
}))
vi.mock('../api/skills-api', () => ({
  listSkills: vi.fn(async () => ({ skills: [] })),
  listThreadSkills: vi.fn(async () => ({ base_skills: [], extra_skills: [], warnings: [] })),
  refreshThreadSkills: vi.fn()
}))

const THREAD = '00000000-0000-0000-0000-00000000000a'
const OTHER = '00000000-0000-0000-0000-00000000000b'

function recognition() {
  let resolve!: (text: string) => void
  let reject!: (reason: string) => void
  const result = new Promise<string>((ok, fail) => { resolve = ok; reject = fail })
  return { result, resolve, reject }
}

describe('desktop Mandarin dictation in the shared composer', () => {
  let harness: ReactHarness
  let speech: ReturnType<typeof recognition>
  const progress = vi.fn<() => Promise<unknown>>()
  const invoke = vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>()
  const input = () => harness.host.querySelector('textarea')!
  const mic = () => harness.host.querySelector<HTMLButtonElement>('.ark-composer__dictation')
  const send = () => harness.host.querySelector<HTMLButtonElement>('.ark-composer__sendbtn')!
  const finish = () => harness.host.querySelector<HTMLButtonElement>('.ark-dictation__finish')
  const meter = () => harness.host.querySelector('[role=meter]')
  const reads = () => invoke.mock.calls.filter(([name]) => name === 'dictation_progress')
  const tick = async (ms = 100) => {
    await act(async () => { await vi.advanceTimersByTimeAsync(ms) })
  }
  const click = async (button: HTMLButtonElement | null) => {
    expect(button).not.toBeNull()
    await act(async () => { button!.click() })
  }
  const enter = async () => {
    await act(async () => { input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
  }

  beforeEach(() => {
    installBrowserStubs()
    speech = recognition()
    progress.mockReset().mockResolvedValue(null)
    invoke.mockReset().mockImplementation(async (command) => {
      if (command === 'dictation_supported') return true
      if (command === 'dictation_start') return speech.result
      if (command === 'dictation_progress') return progress()
      if (command === 'dictation_stop') return
      throw new Error('unexpected command')
    })
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke })
    useCodeSessionStore.setState({
      drafts: {}, queuedMessages: {}, commandErrorByThread: {}, sendingByThread: {},
      activeThreadId: THREAD, detailOwner: { threadId: THREAD }, detailStatus: 'ready', streamStatus: 'open', activeTurnId: null
    })
  })

  afterEach(async () => {
    await harness?.unmount()
    vi.useRealTimers()
    vi.unstubAllGlobals()
    vi.clearAllMocks()
  })

  it('shows real level history, timer and temporary transcription without writing the draft', async () => {
    vi.useFakeTimers()
    useCodeSessionStore.getState().setDraft(THREAD, '草稿')
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await tick(500)
    expect(reads()).toHaveLength(0)
    progress.mockResolvedValueOnce({ phase: 'listening', level: 0, elapsedMs: 200, preview: '' })
    progress.mockResolvedValue({ phase: 'listening', level: 65, elapsedMs: 5237, preview: '还没说完' })
    await click(mic())
    const sessionId = invoke.mock.calls[1]?.[1]?.sessionId
    expect(mic()?.querySelector('svg rect')?.getAttribute('width')).toBe('14')
    expect(finish()?.textContent).toContain('结束')
    await tick()
    expect(reads()).toEqual([['dictation_progress', { sessionId }]])
    expect(meter()?.getAttribute('aria-valuenow')).toBe('0')
    expect(meter()?.querySelector('path')?.getAttribute('d')).toBe('')
    await tick()
    expect(meter()?.getAttribute('aria-valuenow')).toBe('65')
    expect(meter()?.querySelector('path')?.getAttribute('d')).toContain('M')
    expect(harness.host.querySelector('.ark-composer__dictation-status time')?.textContent).toBe('00:05')
    expect(harness.text()).toContain('约 2 秒')
    expect(harness.text()).toContain('还没说完')
    expect(input().value).toBe('草稿')
    await click(finish()!)
    expect(invoke).toHaveBeenLastCalledWith('dictation_stop', { sessionId, cancel: false })
    await tick(500)
    expect(reads()).toHaveLength(2)
    expect(harness.text()).toContain('还没说完')
    await act(async () => { speech.resolve('最终内容') })
    expect(harness.text()).not.toContain('还没说完')
    expect(input().value).toBe('草稿 最终内容')
    expect(harness.text()).toContain('已填入草稿')
    expect(startTurn).not.toHaveBeenCalled()
  })

  it('waits for capture before saying the microphone is ready or giving finish instructions', async () => {
    vi.useFakeTimers()
    progress.mockResolvedValueOnce(null)
    progress.mockResolvedValue({ phase: 'listening', level: 0, elapsedMs: 250, preview: '' })
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await tick()
    expect(harness.text()).toContain('准备听写')
    expect(harness.text()).not.toContain('说完请点')
    expect(harness.host.querySelector('.ark-composer__dictation-status time')).toBeNull()
    await tick()
    expect(harness.text()).toContain('正在听写')
    expect(harness.text()).toContain('自动结束')
  })

  it('discloses service uploads and suppresses previews before accepting the final text', async () => {
    vi.useFakeTimers()
    progress.mockResolvedValue({ service: true, phase: 'listening', level: 40, elapsedMs: 2650, preview: '临时内容' })
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await tick()
    expect(harness.text()).toContain('录音结束后')
    expect(harness.text()).toContain('自定义服务')
    expect(harness.text()).not.toContain('临时内容')
    expect(meter()?.getAttribute('aria-valuenow')).toBe('40')
    await click(finish()!)
    expect(harness.text()).toContain('自定义服务')
    expect(input().value).toBe('')
    await act(async () => { speech.resolve('完成转写') })
    expect(input().value).toBe('完成转写')
    expect(startTurn).not.toHaveBeenCalled()
  })

  it('reflects automatic finalization without a second stop or polling after it finishes', async () => {
    vi.useFakeTimers()
    progress.mockResolvedValueOnce(null)
    progress.mockResolvedValue({ phase: 'finishing', level: 16, elapsedMs: 61000, preview: '最后一段' })
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await tick(300)
    expect(harness.text()).toContain('01:01')
    expect(harness.text()).toContain('最后一段')
    expect(mic()?.disabled).toBe(true)
    expect(finish()?.disabled).toBe(true)
    expect(send().disabled).toBe(true)
    await act(async () => { speech.resolve('整句') })
    await tick(500)
    expect(reads()).toHaveLength(2)
    expect(invoke).not.toHaveBeenCalledWith('dictation_stop', expect.anything())
    expect(input().value).toBe('整句')
    expect(input().disabled).toBe(false)
    expect(send().disabled).toBe(false)
  })

  it('serializes polls and ignores a previous session finishing after cancellation', async () => {
    vi.useFakeTimers()
    let complete!: (value: unknown) => void
    progress.mockReturnValueOnce(new Promise((resolve) => { complete = resolve }))
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await tick(700)
    expect(reads()).toHaveLength(1)
    await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    speech = recognition()
    await click(mic())
    await act(async () => { complete({ phase: 'finishing', level: 83, elapsedMs: 5400, preview: '旧会话' }) })
    await tick()
    expect(reads()).toHaveLength(2)
    expect(harness.text()).not.toContain('旧会话')
    expect(mic()?.disabled).toBe(false)
  })

  it('retains manual stop and draft insertion with an older shell', async () => {
    vi.useFakeTimers()
    progress.mockRejectedValue(new Error('unsupported'))
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await tick(1000)
    expect(reads()).toHaveLength(1)
    expect(harness.text()).not.toContain('自动结束')
    expect(meter()).toBeNull()
    await click(finish()!)
    await act(async () => { speech.resolve('旧版听写') })
    expect(input().value).toBe('旧版听写')
  })

  it('does not offer the microphone in browsers or on unsupported/older hosts', async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', undefined)
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    expect(mic()).toBeNull()
    expect(invoke).not.toHaveBeenCalled()
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke })
    invoke.mockResolvedValueOnce(false).mockRejectedValueOnce('unsupported')
    await harness.render(<Composer key="unsupported" threadId={THREAD} />)
    expect(mic()).toBeNull()
    await harness.render(<Composer key="old" threadId={THREAD} />)
    expect(mic()).toBeNull()
    expect(invoke.mock.calls.map(([command]) => command)).toEqual(['dictation_supported', 'dictation_supported'])
  })

  it('waits for the final text and preserves edits made while listening, with no implicit send', async () => {
    useCodeSessionStore.getState().setDraft(THREAD, '原文')
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    expect(invoke.mock.calls).toEqual([['dictation_supported']])
    await click(mic())
    const id = invoke.mock.calls[1]?.[1]?.sessionId
    expect(id).toMatch(/^[A-Za-z0-9-]{1,64}$/)
    expect(invoke).toHaveBeenCalledWith('dictation_start', { sessionId: id })
    expect(harness.host.querySelector('[role=status]')?.textContent).toContain('听写')
    expect(input().disabled).toBe(false)
    expect(send().disabled).toBe(true)
    await enter()
    await act(async () => { useCodeSessionStore.getState().setDraft(THREAD, '原文和手打') })
    await click(mic())
    expect(invoke).toHaveBeenCalledWith('dictation_stop', { sessionId: id, cancel: false })
    expect(mic()?.disabled).toBe(true)
    await enter()
    await act(async () => { speech.resolve('  普通话  ') })
    expect(input().value).toBe('原文和手打 普通话')
    expect(send().disabled).toBe(false)
    expect(startTurn).not.toHaveBeenCalled()
    await enter()
    expect(startTurn).toHaveBeenCalledWith(THREAD, { text: '原文和手打 普通话', attachment_ids: [] })
  })

  it('also fills an unsent new task without creating a thread', async () => {
    const start = vi.fn(async () => true)
    useCodeSessionStore.setState({ streamStatus: 'closed' })
    harness = await mountWithProviders(<Composer threadId={null} onPendingStart={start} />)
    await click(mic())
    await enter()
    await act(async () => { speech.resolve('新任务') })
    expect(useCodeSessionStore.getState().drafts).toEqual({ [NEW_TASK_DRAFT_KEY]: '新任务' })
    expect(start).not.toHaveBeenCalled()
  })

  it('never submits a live steer or queued draft during dictation', async () => {
    useCodeSessionStore.setState({ activeTurnId: 'run', drafts: { [THREAD]: '正在处理\n' } })
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await enter()
    await act(async () => { speech.resolve('补充说明') })
    expect(input().value).toBe('正在处理\n补充说明')
    expect(steerTurn).not.toHaveBeenCalled()
    expect(useCodeSessionStore.getState().queuedMessages).toEqual({})
  })

  it('cancels with Esc, ignores the old result and lets the next session finish', async () => {
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    const first = speech
    const id = invoke.mock.calls[1]?.[1]?.sessionId
    await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    expect(invoke).toHaveBeenCalledWith('dictation_stop', { sessionId: id, cancel: true })
    speech = recognition()
    await click(mic())
    const starts = invoke.mock.calls.filter(([name]) => name === 'dictation_start')
    expect(starts[1]?.[1]?.sessionId).not.toBe(id)
    await act(async () => { first.resolve('已取消') })
    expect(input().value).toBe('')
    expect(mic()?.getAttribute('aria-pressed')).toBe('true')
    await act(async () => { speech.resolve('保留') })
    expect(input().value).toBe('保留')
  })

  it('allows cancellation while stopping and discards the pending result', async () => {
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await click(mic())
    await click(harness.host.querySelector('.ark-dictation__cancel'))
    expect(invoke).toHaveBeenLastCalledWith('dictation_stop', expect.objectContaining({ cancel: true }))
    await act(async () => { speech.resolve('已放弃') })
    expect(input().value).toBe('')
    expect(harness.host.querySelector('[role=alert]')).toBeNull()
  })

  it('cancels on switching threads and on unmount even when the bridge resolves late', async () => {
    useCodeSessionStore.setState({ drafts: { [THREAD]: 'A', [OTHER]: 'B' } })
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await harness.render(<Composer threadId={OTHER} />)
    expect(invoke).toHaveBeenCalledWith('dictation_stop', expect.objectContaining({ cancel: true }))
    await act(async () => { speech.resolve('迟到') })
    expect(input().value).toBe('B')
    speech = recognition()
    await click(mic())
    await harness.render(<main />)
    await act(async () => { speech.resolve('迟到') })
    expect(invoke.mock.calls.filter(([name]) => name === 'dictation_stop')).toHaveLength(2)
    expect(useCodeSessionStore.getState().drafts).toEqual({ [THREAD]: 'A', [OTHER]: 'B' })
  })

  it.each([
    ['busy', '其他'], ['recognizer_missing', '普通话'], ['microphone', '麦克风'], ['no_speech', '语音'],
    ['permission_denied', '系统设置'], ['offline_unavailable', '语言包'],
    ['service_auth', 'API Key'], ['service_unavailable', '连接'], ['service_rejected', '拒绝'],
    ['service_response', '响应'], ['settings_unavailable', '语音输入'],
    ['failed', '失败'], ['timeout', '超时'], ['unknown private error', '失败'], ['cancelled', '']
  ])('handles %s without changing the draft or exposing bridge errors', async (code, hint) => {
    useCodeSessionStore.getState().setDraft(THREAD, '草稿')
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await act(async () => { speech.reject(code) })
    expect(input().value).toBe('草稿')
    expect(mic()?.disabled).toBe(false)
    const alert = harness.host.querySelector('[role=alert]')
    if (hint) expect(alert?.textContent).toContain(hint)
    else expect(alert).toBeNull()
    expect(harness.text()).not.toContain(code)
  })

  it('treats empty transcripts as no speech and keeps the draft unchanged', async () => {
    useCodeSessionStore.getState().setDraft(THREAD, '保留原文')
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await act(async () => { speech.resolve('   ') })
    expect(input().value).toBe('保留原文')
    expect(harness.host.querySelector('[role=alert]')?.textContent).toContain('语音')
  })

  it('releases the session on pagehide without an additional cancellation on unmount', async () => {
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    await act(async () => { window.dispatchEvent(new Event('pagehide')) })
    await harness.render(<main />)
    expect(invoke.mock.calls.filter(([name]) => name === 'dictation_stop')).toHaveLength(1)
    await act(async () => { speech.reject('failed') })
    expect(useCodeSessionStore.getState().commandErrorByThread[THREAD]).toBeNull()
  })

  it('cancels a failed stop and ignores a late result', async () => {
    harness = await mountWithProviders(<Composer threadId={THREAD} />)
    await click(mic())
    invoke.mockRejectedValueOnce('failed')
    await click(mic())
    expect(invoke).toHaveBeenLastCalledWith('dictation_stop', expect.objectContaining({ cancel: true }))
    await act(async () => { speech.resolve('错误结果') })
    expect(input().value).toBe('')
    expect(mic()?.disabled).toBe(false)
    expect(harness.host.querySelector('[role=alert]')?.textContent).toContain('失败')
  })
})
