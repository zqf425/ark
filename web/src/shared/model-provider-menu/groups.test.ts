import { describe, expect, it } from 'vitest'
import type { ProviderView } from '../contracts'
import { resolveModelProviderSelection, toDefaultModelGroups, toModelProviderGroups, toSpeechModelGroups } from './groups'

function provider(id: string, model: string, inventory: string[] = []): ProviderView {
  return {
    id,
    base_url: 'https://example.test',
    endpoint_format: 'openai_chat',
    model,
    enabled: true,
    is_default: false,
    has_api_key: true,
    models: inventory.map((item) => ({ id: item }))
  }
}

describe('two-level provider/model menu grouping', () => {
  it('puts the default model first, trims ids and drops duplicates', () => {
    const groups = toModelProviderGroups([
      provider('p1', 'glm', ['glm', ' qwen ', '', 'kimi']),
      provider('p2', 'gpt', [])
    ])
    expect(groups).toEqual([
      { id: 'p1', label: 'p1', models: ['glm', 'qwen', 'kimi'] },
      { id: 'p2', label: 'p2', models: ['gpt'] }
    ])
  })

  it('uses the provider label when present', () => {
    const withLabel = { ...provider('p', 'm'), label: 'DeepSeek 官方' }
    const [first] = toModelProviderGroups([withLabel])
    expect(first?.label).toBe('DeepSeek 官方')
  })

  it('excludes speech-only providers while keeping disabled chat providers visible', () => {
    const disabled = { ...provider('off', 'chat'), enabled: false }
    const speech = { ...provider('speech', '  '), speech_models: ['asr'] }
    const expected = [{ id: 'off', label: 'off', models: ['chat'] }]
    expect(toModelProviderGroups([disabled, speech])).toEqual(expected)
    expect(toDefaultModelGroups([disabled, speech])).toEqual(expected)
  })

  it('groups only speech models from enabled providers and keeps their labels', () => {
    const groups = toSpeechModelGroups([
      provider('chat', 'chat'),
      { ...provider('off', ''), enabled: false, speech_models: ['asr'] },
      { ...provider('mixed', 'chat'), label: ' Both ', speech_models: [' a ', 'b', '', 'a'] },
      { ...provider('voice', ''), speech_models: ['a'] }
    ])
    expect(groups).toEqual([
      { id: 'mixed', label: 'Both', models: ['a', 'b'] },
      { id: 'voice', label: 'voice', models: ['a'] }
    ])
  })

  it('default-model groups expose the stored model plus the whole inventory', () => {
    const groups = toDefaultModelGroups([
      provider('p1', 'glm', ['glm', 'qwen', 'kimi']),
      provider('p2', 'gpt', [])
    ])
    expect(groups).toEqual([
      { id: 'p1', label: 'p1', models: ['glm', 'qwen', 'kimi'] },
      { id: 'p2', label: 'p2', models: ['gpt'] }
    ])
  })

  it('resolves an explicit selection over the fallback', () => {
    const groups = toModelProviderGroups([provider('p1', 'glm', ['qwen']), provider('p2', 'gpt')])
    const resolved = resolveModelProviderSelection(
      groups, { providerId: 'p2', model: 'gpt' }, { providerId: 'p1', model: 'glm' }
    )
    expect(resolved).toEqual({ group: groups[1], model: 'gpt', isDefault: false })
  })

  it('previews the effective default when no override is stored', () => {
    const groups = toModelProviderGroups([provider('p1', 'glm'), provider('p2', 'gpt')])
    const resolved = resolveModelProviderSelection(
      groups, { providerId: '', model: '' }, { providerId: 'p1', model: 'glm' }
    )
    expect(resolved).toEqual({ group: groups[0], model: 'glm', isDefault: true })
  })

  it('reports no group when the named provider is gone and there is no fallback', () => {
    const groups = toModelProviderGroups([provider('p1', 'glm')])
    const resolved = resolveModelProviderSelection(groups, { providerId: 'ghost', model: 'x' })
    expect(resolved.group).toBeNull()
    expect(resolved.model).toBe('x')
  })
})
