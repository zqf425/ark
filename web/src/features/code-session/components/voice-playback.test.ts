// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { speakReply } from './voice-playback'

class Utterance {
  voice: SpeechSynthesisVoice | null = null
  lang = ''
  onend: (() => void) | null = null
  onerror: (() => void) | null = null

  constructor(readonly text: string) {}
}

const mandarin = { lang: 'zh-CN', localService: true }
const remote = { lang: 'zh-CN', localService: false }
const english = { lang: 'en-US', localService: true }

function browserSynth() {
  const synth = Object.assign(new EventTarget(), {
    cancel: vi.fn(),
    speak: vi.fn<(utterance: Utterance) => void>(),
    getVoices: vi.fn(() => [remote, english, mandarin])
  })
  vi.stubGlobal('speechSynthesis', synth)
  vi.stubGlobal('SpeechSynthesisUtterance', Utterance)
  return synth
}

describe('local reply playback', () => {
  let control: AbortController
  let synth: ReturnType<typeof browserSynth>

  beforeEach(() => {
    vi.useFakeTimers()
    control = new AbortController()
    synth = browserSynth()
  })

  afterEach(() => {
    control.abort()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it('speaks prose with an explicit local Mandarin voice and avoids reading logs and markup', async () => {
    synth.speak.mockImplementation((line) => line.onend?.())
    const text = [
      '## 检查结果',
      '请看**最新**[报告](https://host/report?token=hidden)。',
      '',
      '~~~rust', 'let secret = 12;', '~~~',
      '',
      '- 测试通过。',
      '- 详见 https://host/private',
      '',
      '[INFO] raw log',
      '2026-01-01 12:00:00 warning',
      '',
      '![图片](https://host/image.jpg)'
    ].join('\n')
    await expect(speakReply(text, control.signal)).resolves.toBe('spoken')
    expect(synth.speak).toHaveBeenCalledTimes(1)
    const line = synth.speak.mock.calls[0]![0]
    expect(line.voice).toBe(mandarin)
    expect(line.lang).toBe(mandarin.lang)
    expect(line.text).toBe('检查结果 请看最新报告。 测试通过。 详见')
    control.abort()
    expect(synth.cancel).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('skips code-only replies and limits speech even with no sentence boundary', async () => {
    synth.speak.mockImplementation((line) => line.onend?.())
    await expect(speakReply('~~~sh\nmake\n~~~', control.signal)).resolves.toBe('spoken')
    expect(synth.speak).not.toHaveBeenCalled()
    await expect(speakReply('你'.repeat(10_000), control.signal)).resolves.toBe('spoken')
    expect(synth.speak.mock.calls[0]![0].text.length).toBeLessThanOrEqual(240)
  })

  it('waits for the WebView to populate the local voice list once', async () => {
    synth.getVoices.mockReturnValue([])
    synth.speak.mockImplementation((line) => line.onend?.())
    const pending = speakReply('确认', control.signal)
    expect(synth.speak).not.toHaveBeenCalled()
    synth.getVoices.mockReturnValue([mandarin])
    synth.dispatchEvent(new Event('voiceschanged'))
    synth.dispatchEvent(new Event('voiceschanged'))
    await expect(pending).resolves.toBe('spoken')
    expect(synth.speak).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('never falls back to a remote or default voice', async () => {
    synth.getVoices.mockReturnValue([remote, english])
    const pending = speakReply('保密', control.signal)
    await vi.advanceTimersByTimeAsync(3_000)
    await expect(pending).resolves.toBe('unavailable')
    synth.getVoices.mockReturnValue([mandarin])
    synth.dispatchEvent(new Event('voiceschanged'))
    expect(synth.speak).not.toHaveBeenCalled()
    expect(synth.cancel).not.toHaveBeenCalled()
  })

  it('rejects a stale reply before dispatch and detaches a waiting voice listener', async () => {
    synth.getVoices.mockReturnValue([])
    const pending = speakReply('原会话', control.signal)
    control.abort()
    await expect(pending).resolves.toBe('cancelled')
    synth.getVoices.mockReturnValue([mandarin])
    synth.dispatchEvent(new Event('voiceschanged'))
    await expect(speakReply('已离开', control.signal)).resolves.toBe('cancelled')
    expect(synth.speak).not.toHaveBeenCalled()
    expect(synth.cancel).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('cancels active speech once even if cancel triggers synchronous onend', async () => {
    synth.cancel.mockImplementation(() => synth.speak.mock.calls[0]![0].onend?.())
    const pending = speakReply('停止', control.signal)
    await vi.advanceTimersByTimeAsync(0)
    control.abort()
    await expect(pending).resolves.toBe('cancelled')
    expect(synth.cancel).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('stops a stalled browser queue even when the engine emits no callbacks', async () => {
    const pending = speakReply('等待超时', control.signal)
    await vi.advanceTimersByTimeAsync(65_000)
    await expect(pending).resolves.toBe('unavailable')
    expect(synth.cancel).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('recovers from missing APIs and engine errors without leaving listeners behind', async () => {
    synth.speak.mockImplementationOnce((line) => line.onerror?.())
    await expect(speakReply('失败', control.signal)).resolves.toBe('unavailable')
    synth.speak.mockImplementationOnce(() => { throw new Error('denied') })
    await expect(speakReply('拒绝', control.signal)).resolves.toBe('unavailable')
    vi.stubGlobal('speechSynthesis', undefined)
    await expect(speakReply('缺少合成', control.signal)).resolves.toBe('unavailable')
    expect(vi.getTimerCount()).toBe(0)
  })
})
