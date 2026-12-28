import { describe, expect, it } from 'vitest'
import { buildEntry, draftFromView, emptyDraft, removeFirstModel } from './ProviderDraft'
import { appendManualModel, mergeImportedModels, updateInventoryItem } from './ProviderCatalog'

describe('provider edit draft', () => {
  it('preserves full-entry advanced fields through the edit round trip', () => {
    const draft = draftFromView({
      id: 'gateway', base_url: 'https://gateway.example/v1', endpoint_format: 'openai_chat',
      model: 'gpt-4o', enabled: true, api_key: 'secret', headers: { 'X-Test': 'yes' },
      max_tokens: 4096, temperature: 0.25
    })
    expect(draft).toMatchObject({
      headers_text: JSON.stringify({ 'X-Test': 'yes' }, null, 2),
      max_tokens: '4096', temperature: '0.25'
    })
    expect(buildEntry(draft, true)).toMatchObject({
      ok: true,
      entry: { headers: { 'X-Test': 'yes' }, max_tokens: 4096, temperature: 0.25 }
    })
  })

  it.each(['auto', 'audio_transcriptions', 'chat_audio_url', 'chat_input_audio'] as const)(
    'preserves the provider transcription protocol %s while editing chat metadata', (speech_protocol) => {
      const draft = draftFromView({
        id: 'gateway', base_url: 'https://gateway.example/v1', endpoint_format: 'openai_chat',
        model: 'multi', enabled: true, headers: {}, speech_models: ['multi', 'asr'], speech_protocol
      })
      expect(buildEntry({ ...draft, temperature: '0.5' }, true)).toMatchObject({
        ok: true, entry: { speech_protocol, speech_models: ['multi', 'asr'], temperature: 0.5 }
      })
    }
  )

  it('keeps an absent protocol omitted for a legacy or redacted entry', () => {
    const legacy = {
      id: 'gateway', base_url: 'https://gateway.example/v1', endpoint_format: 'openai_chat',
      model: 'multi', enabled: true, speech_models: ['multi']
    }
    for (const entry of [
      { ...legacy, headers: {} },
      { ...legacy, has_api_key: true, models: [], is_default: false }
    ]) {
      const result = buildEntry(draftFromView(entry), true)
      expect(result.ok).toBe(true)
      if (result.ok) expect(result.entry).not.toHaveProperty('speech_protocol')
    }
  })

  it('prefills the stored api key and keeps an existing label on save', () => {
    const draft = draftFromView({
      id: 'gateway',
      label: 'Gateway',
      base_url: 'https://gateway.example/v1',
      endpoint_format: 'openai_chat',
      model: 'gpt-4o',
      enabled: true,
      is_default: true,
      has_api_key: true,
      api_key_hint: 'sk-1***ef',
      models: []
    }, 'sk-1234567890abcdef')

    expect(draft.api_key).toBe('sk-1234567890abcdef')
    expect(buildEntry(draft, true)).toMatchObject({
      ok: true,
      entry: { label: 'Gateway', api_key: 'sk-1234567890abcdef' }
    })
  })
})

describe('provider model inventory helpers', () => {
  it('imports catalog metadata into the entry the user saves', () => {
    const draft = {
      ...emptyDraft(),
      id: 'gateway',
      base_url: 'https://gateway.example/v1',
      api_key: 'secret',
      model: 'vision-model'
    }

    const merged = mergeImportedModels(draft, [
      { id: 'vision-model', label: null, alreadyPresent: false, context_window_tokens: 128_000, supports_vision: true },
      { id: 'plain-model', label: null, alreadyPresent: false }
    ])
    const built = buildEntry(merged, false)

    expect(built).toMatchObject({
      ok: true,
      entry: {
        model: 'vision-model',
        context_window_tokens: 128_000,
        supports_vision: true,
        // A row with no catalog metadata is persisted with the 256K fallback,
        // so the runtime never sees an unknown window after an import.
        models: [{ id: 'plain-model', context_window_tokens: 256_000, supports_vision: undefined }]
      }
    })
  })

  it('keeps per-model metadata valid: a non-positive window fails the save', () => {
    const draft = {
      ...emptyDraft(),
      id: 'gateway',
      base_url: 'https://gateway.example/v1',
      api_key: 'secret',
      model: 'default',
      models: [{ id: 'bad', context_window_tokens: 0 }]
    }

    const built = buildEntry(draft, false)

    expect(built).toMatchObject({ ok: false })
  })

  it('patches one inventory row in place without touching the others', () => {
    const draft = {
      ...emptyDraft(),
      model: 'default',
      models: [
        { id: 'a', context_window_tokens: 128_000 },
        { id: 'b' }
      ]
    }

    const patched = updateInventoryItem(draft, 'b', { supports_vision: true, context_window_tokens: 32_000 })

    expect(patched.models).toEqual([
      { id: 'a', context_window_tokens: 128_000 },
      { id: 'b', context_window_tokens: 32_000, supports_vision: true }
    ])

    // Clearing restores "unknown": the key is dropped, not written as null.
    const cleared = updateInventoryItem(patched, 'a', { context_window_tokens: undefined })
    expect(cleared.models[0]).toEqual({ id: 'a' })
  })
})

describe('manual model append', () => {
  it('adds a hand-entered id with no assumed metadata', () => {
    const draft = { ...emptyDraft(), model: 'default' }

    const appended = appendManualModel(draft, ' custom-model ')

    expect(appended.models).toEqual([{ id: 'custom-model' }])
  })

  it('backfills an empty default model instead of the inventory', () => {
    const draft = emptyDraft()

    const appended = appendManualModel(draft, 'first-model')

    expect(appended.model).toBe('first-model')
    expect(appended.models).toEqual([])
  })

  it('is a no-op for duplicates of the default or inventory rows', () => {
    const draft = { ...emptyDraft(), model: 'default', models: [{ id: 'listed' }] }

    expect(appendManualModel(draft, 'default')).toBe(draft)
    expect(appendManualModel(draft, ' listed ')).toBe(draft)
    expect(appendManualModel(draft, '')).toBe(draft)
  })
})

describe('independent provider model capabilities', () => {
  const initial = { ...emptyDraft(), id: 'mix', base_url: 'https://gateway.test/v1' }

  it('round-trips keyless transcription-only models separately from the chat rows', () => {
    const draft = { ...initial, speechOnlyText: ' one \ntwo\none\n' }
    const result = buildEntry(draft, false)
    expect(result).toMatchObject({ ok: true, entry: { model: '', models: [], speech_models: ['one', 'two'] } })
    if (!result.ok) return
    expect(result.entry.context_window_tokens).toBeUndefined()
    expect(result.entry.supports_vision).toBeUndefined()
    expect(result.entry.api_key).toBeUndefined()
    expect(buildEntry(draftFromView(result.entry), true)).toEqual(result)
    expect(buildEntry(appendManualModel(draft, 'chat'), false)).toMatchObject({ ok: false })
    expect(appendManualModel(draft, 'one')).toBe(draft)
  })

  it('keeps each chat model and its capabilities through import, reload, promotion and clearing', () => {
    const merged = mergeImportedModels({ ...initial, api_key: 'key', speechOnlyText: 'only' }, [
      { id: 'A', speech: true, video: true, alreadyPresent: false, label: null, supports_vision: true },
      { id: 'B', video: true, alreadyPresent: false, label: null, context_window_tokens: 128000, supports_vision: false },
      { id: 'C', speech: true, alreadyPresent: false, label: null }
    ])
    const saved = buildEntry(merged, false)
    expect(saved).toMatchObject({
      ok: true, entry: {
        model: 'A', supports_vision: true,
        models: [{ id: 'B', supports_vision: false }, { id: 'C' }],
        speech_models: ['A', 'C', 'only'], video_models: ['A', 'B']
      }
    })
    if (!saved.ok) return
    const reloaded = draftFromView(saved.entry)
    expect(reloaded.speechOnlyText).toBe('only')
    expect(buildEntry(reloaded, true)).toEqual(saved)
    const promoted = removeFirstModel(reloaded)
    expect(buildEntry(promoted, true)).toMatchObject({ ok: true, entry: {
      model: 'B', supports_vision: false, context_window_tokens: 128000,
      speech_models: ['C', 'only'], video_models: ['B']
    } })
    expect(buildEntry({ ...promoted, video: false, models: [], speechOnlyText: '' }, true))
      .toMatchObject({ ok: true, entry: { speech_models: [], video_models: [] } })
  })

  it('prevents duplicate model rows and counts all dictation candidates toward the speech cap', () => {
    const mixed = { ...initial, model: 'chat', speech: true, api_key: 'key' }
    expect(buildEntry({ ...mixed, models: [{ id: ' chat ' }] }, true).ok).toBe(false)
    expect(buildEntry({ ...mixed, speechOnlyText: ' chat ' }, true).ok).toBe(false)
    const speechOnlyText = Array.from({ length: 64 }, (_, i) => 's' + i).join('\n')
    expect(buildEntry({ ...mixed, speechOnlyText, speech: false }, true).ok).toBe(true)
    expect(buildEntry({ ...mixed, speechOnlyText }, true).ok).toBe(false)
  })
})
