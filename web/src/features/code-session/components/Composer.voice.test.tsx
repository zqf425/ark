// @vitest-environment jsdom
import { act, StrictMode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installBrowserStubs, mountWithProviders, type ReactHarness } from '../../../shared/testing/react-harness'
import { useI18n } from '../../../shared/i18n'
import { useCodeSessionStore as store } from '../state/store'
import { startTurn, steerTurn } from '../api/turns-api'
import { associateAttachment } from '../api/attachments-api'
import { Composer } from './Composer'

vi.mock('../api/turns-api', () => ({ startTurn: vi.fn(), steerTurn: vi.fn(), interruptTurn: vi.fn() }))
vi.mock('../api/attachments-api', () => ({
  associateAttachment: vi.fn(), fetchAttachmentObjectUrl: vi.fn(async () => 'blob:fixture'), releaseAttachmentObjectUrl: vi.fn()
}))
vi.mock('./ComposerRuntimeControls', () => ({
  AutonomyPicker: () => null, WorkspacePicker: () => null, ContextRing: () => null, ModelPicker: () => null
}))
vi.mock('../api/skills-api', () => ({
  listSkills: vi.fn(async () => ({ skills: [] })),
  listThreadSkills: vi.fn(async () => ({ base_skills: [], extra_skills: [], warnings: [] }))
}))

function ReadAloudControl() {
  const { voiceReadAloud, setVoiceReadAloud } = useI18n()
  return <button id="playback" onClick={() => setVoiceReadAloud(!voiceReadAloud)} />
}

const thread = 'voice-thread'
const turn = 'voice-turn'
const receipt = { thread_id: thread, turn_id: turn, state: 'running', started_at: '' }
function recording() {
  let resolve!: (text: string) => void
  let reject!: (reason: string) => void
  const result = new Promise<string>((ok, fail) => { resolve = ok; reject = fail })
  return { result, resolve, reject }
}

describe('voice conversation in the shared composer', () => {
  let harness: ReactHarness
  let speech: ReturnType<typeof recording>
  const invoke = vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>()
  const button = () => harness.host.querySelector<HTMLButtonElement>('.ark-composer__voice')
  const playback = () => harness.host.querySelector<HTMLButtonElement>('.ark-composer__dictation-status [role="switch"]')
  const send = () => harness.host.querySelector<HTMLButtonElement>('.ark-composer__sendbtn')
  const starts = () => invoke.mock.calls.filter(([cmd]) => cmd === 'dictation_start')
  const click = async (el: HTMLButtonElement | null) => {
    expect(el).not.toBeNull()
    await act(async () => { el!.click() })
  }
  const say = async (text: string) => {
    await act(async () => { speech.resolve(text) })
  }
  const mount = async () => {
    harness = await mountWithProviders(<Composer threadId={thread} />)
  }

  beforeEach(() => {
    installBrowserStubs()
    speech = recording()
    vi.mocked(startTurn).mockReset().mockResolvedValue(receipt)
    vi.mocked(steerTurn).mockReset().mockResolvedValue(undefined)
    invoke.mockReset().mockImplementation(async (command) => {
      if (command === 'dictation_supported') return true
      if (command === 'dictation_start') return speech.result
      return null
    })
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke })
    store.setState({
      drafts: {}, attachmentDrafts: {}, queuedMessages: {}, commandErrorByThread: {}, sendingByThread: {},
      activeThreadId: thread, detailOwner: { threadId: thread }, detailStatus: 'ready', streamStatus: 'open',
      activeTurnId: null, turnState: {}, itemsById: {}, itemOrder: [], pendingFirstTurn: null
    })
  })

  afterEach(async () => {
    await harness?.unmount()
    vi.useRealTimers()
    vi.unstubAllGlobals()
    vi.clearAllMocks()
  })

  it('switches the right button on meaningful input without starting the mic on Enter', async () => {
    await mount()
    expect(button()?.getAttribute('aria-pressed')).toBe('false')
    expect(send()).toBeNull()
    await act(async () => { store.getState().setDraft(thread, '  ') })
    await act(async () => { harness.host.querySelector('textarea')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    expect(starts()).toHaveLength(0)
    expect(button()).not.toBeNull()
    await act(async () => { store.getState().setDraft(thread, '好') })
    expect(button()).toBeNull()
    expect(send()?.disabled).toBe(false)
    await act(async () => { store.getState().clearDraft(thread) })
    expect(button()).not.toBeNull()
  })

  it.each(['image/png', 'text/plain'])('sends %s by itself through the authorized attachment path', async (mime) => {
    store.setState({ attachmentDrafts: { [thread]: [{ id: 'att', name: 'sample', mime }] } })
    await mount()
    expect(button()).toBeNull()
    await click(send())
    expect(associateAttachment).toHaveBeenCalledWith(thread, 'att')
    expect(startTurn).toHaveBeenCalledWith(thread, { text: '请查看附件。', attachment_ids: ['att'] })
    expect(button()).not.toBeNull()
  })

  it('isolates read-aloud from single dictation, global preferences and the next voice chat', async () => {
    await mount()
    const saved = localStorage.getItem('ark.ui.preferences')
    expect(playback()).toBeNull()
    await click(harness.host.querySelector('.ark-composer__dictation'))
    expect(playback()).toBeNull()
    await act(async () => { speech.reject('cancelled') })
    speech = recording()
    await click(button())
    expect(playback()?.getAttribute('aria-checked')).toBe('false')
    await click(playback())
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    expect(localStorage.getItem('ark.ui.preferences')).toBe(saved)
    expect(starts()).toHaveLength(2)
    expect(startTurn).not.toHaveBeenCalled()
    await click(button())
    expect(playback()).toBeNull()
    speech = recording()
    await click(button())
    expect(playback()?.getAttribute('aria-checked')).toBe('false')
  })

  it('can temporarily mute an enabled default without changing the next session', async () => {
    harness = await mountWithProviders(<><ReadAloudControl /><Composer threadId={thread} /></>)
    await click(harness.host.querySelector('#playback'))
    const saved = localStorage.getItem('ark.ui.preferences')
    await click(button())
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    await click(playback())
    expect(playback()?.getAttribute('aria-checked')).toBe('false')
    await say('静音')
    expect(playback()?.getAttribute('aria-checked')).toBe('false')
    expect(starts()).toHaveLength(1)
    await click(button())
    speech = recording()
    await click(button())
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    expect(localStorage.getItem('ark.ui.preferences')).toBe(saved)
  })

  it('posts the final phrase only, waits for its own answer and listens again', async () => {
    await mount()
    await click(button())
    expect(starts()).toHaveLength(1)
    expect(button()?.getAttribute('aria-pressed')).toBe('true')
    expect(harness.host.querySelector<HTMLButtonElement>('.ark-composer__dictation')?.disabled).toBe(true)
    await say('  帮我检查代码 ')
    expect(startTurn).toHaveBeenCalledWith(thread, expect.objectContaining({ text: '帮我检查代码', attachment_ids: [] }))
    await act(async () => { store.setState({ turnState: { unrelated: 'completed' } }) })
    expect(starts()).toHaveLength(1)
    speech = recording()
    await act(async () => { store.setState({ turnState: { [turn]: 'completed' } }) })
    expect(starts()).toHaveLength(2)
    expect(starts()[1]?.[1]?.sessionId).not.toBe(starts()[0]?.[1]?.sessionId)
    vi.mocked(startTurn).mockResolvedValueOnce({ ...receipt, turn_id: 'second-turn' })
    await say('再检查一下')
    expect(startTurn).toHaveBeenCalledTimes(2)
  })

  it('carries only the accepted first turn into the new thread, including a StrictMode mount', async () => {
    const receiptPending = recording()
    store.setState({ activeThreadId: null, streamStatus: 'closed', detailOwner: null })
    harness = await mountWithProviders(<Composer threadId={null} onPendingStart={async (text, ids, goal, voice) => {
      expect([text, ids, goal]).toEqual(['开始', [], undefined])
      await receiptPending.result
      voice!.onStarted(thread, turn)
      return true
    }} />)
    await click(button())
    await say('开始')
    await click(playback())
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    await act(async () => { receiptPending.resolve('accepted') })
    speech = recording()
    store.setState({ activeThreadId: thread })
    await harness.render(<StrictMode><Composer threadId={thread} /></StrictMode>)
    expect(starts()).toHaveLength(1)
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    // The initial detail can precede the POST's first event. An idle seed isn't a reply.
    await act(async () => { store.setState({ detailOwner: { threadId: thread }, streamStatus: 'open' }) })
    expect(starts()).toHaveLength(1)
    expect(button()?.getAttribute('aria-pressed')).toBe('true')
    await act(async () => { store.setState({ activeTurnId: turn, turnState: { [turn]: 'running' } }) })
    expect(starts()).toHaveLength(1)
    await act(async () => { store.setState({ activeTurnId: null, turnState: { [turn]: 'completed' } }) })
    expect(starts()).toHaveLength(2)
    expect(playback()?.getAttribute('aria-checked')).toBe('true')
    await click(button())
    await harness.render(<main />)
    await harness.render(<Composer threadId={thread} />)
    expect(starts()).toHaveLength(2)
  })

  it.each(['default', 'skip', 'disable', 'finish', 'session'])('listens again exactly once after a reply (%s)', async (mode) => {
    const speak = vi.fn<(speech: SpeechSynthesisUtterance) => void>()
    const getVoices = vi.fn(() => [{ localService: true, lang: 'zh-CN' }])
    const cancel = vi.fn()
    vi.stubGlobal('speechSynthesis', Object.assign(new EventTarget(), {
      getVoices, speak, cancel
    }))
    vi.stubGlobal('SpeechSynthesisUtterance', class { constructor(public text: string) {} })
    harness = await mountWithProviders(<><ReadAloudControl /><Composer threadId={thread} /></>)
    const toggle = () => click(harness.host.querySelector<HTMLButtonElement>('#playback'))
    if (mode !== 'default' && mode !== 'session') await toggle()
    await click(button())
    await say('检查代码')
    if (mode === 'session') {
      await click(playback())
      expect(starts()).toHaveLength(1)
    }
    speech = recording()
    const answer = { item_id: 'a', turn_id: turn, created_at: '', kind: 'assistant_message', status: 'completed', text: '检查完成' } as const
    await act(async () => { store.setState({
      turnState: { [turn]: 'completed' }, itemOrder: ['a', 'b'],
      itemsById: { a: answer, b: { ...answer, item_id: 'b', turn_id: 'other', text: '旧消息' } }
    }) })
    if (mode === 'default') {
      expect(getVoices).not.toHaveBeenCalled()
      expect(speak).not.toHaveBeenCalled()
      expect(harness.text()).not.toContain('本机中文朗读不可用')
    } else {
      expect(speak).toHaveBeenCalledWith(expect.objectContaining({ text: '检查完成' }))
      expect(starts()).toHaveLength(1)
      if (mode === 'skip') await click([...harness.host.querySelectorAll('button')].find((btn) => btn.textContent === '跳过朗读')!)
      if (mode === 'disable') await toggle()
      if (mode === 'session') {
        expect(playback()?.getAttribute('aria-checked')).toBe('true')
        await click(playback())
        expect(playback()?.getAttribute('aria-checked')).toBe('false')
      }
      if (mode === 'finish') await act(async () => { speak.mock.calls[0]![0].onend?.(new Event('end') as SpeechSynthesisEvent) })
    }
    expect(cancel).toHaveBeenCalledTimes(mode === 'skip' || mode === 'disable' || mode === 'session' ? 1 : 0)
    expect(starts()).toHaveLength(2)
    expect(startTurn).toHaveBeenCalledTimes(1)
  })

  it('can correct a live turn and keeps the separate interrupt control', async () => {
    store.setState({ activeTurnId: turn, turnState: { [turn]: 'running' } })
    await mount()
    await click(button())
    expect(harness.host.querySelector('.ark-composer__round--stop')).not.toBeNull()
    await say('只看后端')
    expect(steerTurn).toHaveBeenCalledWith(thread, turn, { text: '只看后端', attachment_ids: [] })
    expect(startTurn).not.toHaveBeenCalled()
  })

  it('never reinterprets speech for a finished turn as a new task', async () => {
    store.setState({ activeTurnId: turn })
    await mount()
    await click(button())
    await act(async () => { store.setState({ activeTurnId: null }) })
    await say('只看后端')
    expect(startTurn).not.toHaveBeenCalled()
    expect(steerTurn).not.toHaveBeenCalled()
    expect(store.getState().drafts[thread]).toBe('只看后端')
  })

  it.each(['exit', 'escape', 'edit', 'attachment', 'disconnect', 'pagehide', 'switch'])('drops late speech on %s', async (cause) => {
    await mount()
    await click(button())
    if (cause === 'exit') await click(button())
    if (cause === 'escape') await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
    if (cause === 'edit') await act(async () => { store.getState().setDraft(thread, '手动输入') })
    if (cause === 'attachment') await act(async () => { store.setState({ attachmentDrafts: { [thread]: [{ id: 'att', name: 'f' }] } }) })
    if (cause === 'disconnect') await act(async () => { store.setState({ streamStatus: 'closed' }) })
    if (cause === 'pagehide') await act(async () => { window.dispatchEvent(new Event('pagehide')) })
    if (cause === 'switch') await harness.render(<Composer threadId="other" />)
    await say('失效的语音')
    expect(startTurn).not.toHaveBeenCalled()
    expect(invoke.mock.calls.filter(([name]) => name === 'dictation_stop')).toHaveLength(1)
    expect(store.getState().drafts).toEqual(cause === 'edit' ? { [thread]: '手动输入' } : {})
  })

  it('rearms on silence without a request and stops on device errors', async () => {
    vi.useFakeTimers()
    await mount()
    await click(button())
    const old = speech
    speech = recording()
    await act(async () => { old.reject('no_speech') })
    await act(async () => { await vi.advanceTimersByTimeAsync(600) })
    expect(starts()).toHaveLength(2)
    await act(async () => { speech.reject('microphone') })
    await act(async () => { await vi.advanceTimersByTimeAsync(2000) })
    expect(starts()).toHaveLength(2)
    expect(harness.text()).toContain('麦克风')
    expect(button()?.getAttribute('aria-pressed')).toBe('false')
    expect(startTurn).not.toHaveBeenCalled()
  })

  it('preserves a rejected phrase for manual review without retrying', async () => {
    vi.mocked(startTurn).mockRejectedValueOnce(new Error('transport'))
    await mount()
    await click(button())
    await say('保留这句')
    expect(store.getState().drafts[thread]).toBe('保留这句')
    expect(startTurn).toHaveBeenCalledTimes(1)
    expect(starts()).toHaveLength(1)
  })
})
