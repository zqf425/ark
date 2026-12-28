import { marked, type Token } from 'marked'

const VOICE_WAIT_MS = 1500
const PLAYBACK_LIMIT_MS = 60_000
const MAX_CHARS = 240
type Playback = 'spoken' | 'unavailable' | 'cancelled'

// Walk text tokens only. Never load a model-authored resource or send its URL to speech.
function prose(tokens: Token[] = []): string {
  return tokens.map((token): string => {
    switch (token.type) {
      case 'paragraph':
      case 'heading':
      case 'list_item':
        return prose(token.tokens) + '\n'
      case 'list':
        return prose(token.items)
      case 'link':
        return token.autolink ? '' : prose(token.tokens)
      case 'strong':
      case 'em':
        return prose(token.tokens)
      case 'escape':
        return token.text
      case 'text':
        return token.tokens ? prose(token.tokens) : token.text
      case 'codespan':
        return token.text.length <= 32 ? token.text : ''
      default:
        return ' '
    }
  }).join('')
}

function spokenText(text: string): string {
  const raw = prose(marked.lexer(text.slice(0, 8192)))
    .replace(/(?:\w+:\/\/|www\.)[^\s，。！？]+/giu, '')
    .replace(/^\s*(?:\d{4}-\d{2}-\d{2}[T ]\d\d:|\[?(?:INFO|WARN|DEBUG|ERROR|TRACE)\b|at .+:\d+:\d+).*/gm, '')
    .replace(/\s+/g, ' ').trim()
  const chars = Array.from(raw)
  if (chars.length <= MAX_CHARS) return raw
  const prefix = chars.slice(0, MAX_CHARS).join('')
  return prefix.match(/^.+[。！？.!?]/u)?.[0] ?? prefix
}

function localVoice(synth: SpeechSynthesis): SpeechSynthesisVoice | undefined {
  const voices = synth.getVoices().filter((voice) => voice.localService === true)
  return voices.find(({ lang }) => /^zh[-_](?:cn|hans)(?:[-_]|$)/i.test(lang)) ??
    voices.find(({ lang }) => /^(?:zh|cmn)(?:[-_]|$)/i.test(lang))
}

/** Speak the completed assistant text on-device until aborted. Resolve silently for code-only replies. */
export async function speakReply(text: string, signal: AbortSignal): Promise<Playback> {
  if (signal.aborted) return 'cancelled'
  try {
    const line = spokenText(text)
    if (!line) return 'spoken'
    const synth = window.speechSynthesis
    if (!synth || !window.SpeechSynthesisUtterance) return 'unavailable'
    return await play(synth, new SpeechSynthesisUtterance(line), signal)
  } catch {
    return 'unavailable'
  }
}

function play(synth: SpeechSynthesis, speech: SpeechSynthesisUtterance, signal: AbortSignal): Promise<Playback> {
  return new Promise((resolve) => {
    let started = false
    let settled = false
    let timer: number
    const finish = (result: Playback, stop = false): void => {
      if (settled) return
      settled = true
      window.clearTimeout(timer)
      signal.removeEventListener('abort', abort)
      synth.removeEventListener('voiceschanged', start)
      speech.onend = speech.onerror = null
      if (stop && started) {
        // cancel() can synchronously fire callbacks or throw during WebView teardown.
        try { synth.cancel() } catch { /* Always release the caller. */ }
      }
      resolve(result)
    }
    const abort = (): void => finish('cancelled', true)
    const start = (): void => {
      if (settled || started) return
      try {
        const voice = localVoice(synth)
        if (!voice) return
        // cancel() acts on the entire page queue, so never join someone else's playback.
        if (synth.speaking || synth.pending || synth.paused) return finish('unavailable')
        started = true
        window.clearTimeout(timer)
        timer = window.setTimeout(() => finish('unavailable', true), PLAYBACK_LIMIT_MS)
        speech.voice = voice
        speech.lang = voice.lang
        speech.onend = () => finish('spoken')
        speech.onerror = () => finish('unavailable')
        synth.speak(speech)
      } catch {
        finish('unavailable', true)
      }
    }
    signal.addEventListener('abort', abort, { once: true })
    synth.addEventListener('voiceschanged', start)
    timer = window.setTimeout(() => finish('unavailable'), VOICE_WAIT_MS)
    start()
  })
}
