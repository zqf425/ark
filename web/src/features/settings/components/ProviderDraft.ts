/**
 * Provider draft state and the form→wire builder.
 *
 * Split from ProviderForm.tsx to respect the 1000-line file limit; the
 * component owns only React state, every mapping rule stays here and is
 * unit-testable without a renderer.
 */
import { translateNow } from '../../../shared/i18n/current'
import { parsePastedModelIds, parseProviderHeaders } from './ProviderCatalog'
import {
  ENDPOINT_FORMATS,
  type EndpointFormat,
  type ProviderEntry,
  type ProviderModelInventoryItem,
  type ProviderView,
  type SpeechProtocol
} from '../../../shared/contracts'
import { PROVIDER_DEFAULT_CONTEXT_WINDOW, PROVIDER_MODELS_MAX, type ProviderModelChecks } from '../../../shared/contracts/web-only'

export type ProviderDraft = ProviderModelChecks & {
  id: string
  label: string
  base_url: string
  endpoint_format: EndpointFormat
  model: string
  api_key: string
  enabled: boolean
  headers_text: string
  max_tokens: string
  temperature: string
  context_window_tokens: string
  speechOnlyText: string
  speech_protocol?: SpeechProtocol
  models: (ProviderModelInventoryItem & ProviderModelChecks)[]
}

export function emptyDraft(): ProviderDraft {
  return {
    id: '',
    label: '',
    base_url: '',
    endpoint_format: 'openai_chat',
    model: '',
    api_key: '',
    enabled: true,
    headers_text: '',
    max_tokens: '',
    temperature: '',
    context_window_tokens: String(PROVIDER_DEFAULT_CONTEXT_WINDOW),
    speechOnlyText: '',
    models: []
  }
}

/** Group a ProviderEntry or ProviderView by model ID for both the detail table and edit draft. */
export function providerModels(view: ProviderView | ProviderEntry) {
  const speech = new Set(view.speech_models)
  const video = new Set(view.video_models)
  const chat = [
    { id: view.model, context_window_tokens: view.context_window_tokens, supports_vision: view.supports_vision },
    ...(view.models ?? []).filter((row) => row.id !== view.model)
  ].filter((row) => row.id).map((row) => ({
    ...row, speech: speech.has(row.id), video: video.has(row.id)
  }))
  const chatIds = new Set(chat.map((row) => row.id))
  return { chat, speechOnly: [...speech].filter((id) => !chatIds.has(id)) }
}

/** Seed from the explicit full edit read. The union keeps the redacted-list
 *  caller compatible, while ProviderEntry preserves every advanced field. */
export function draftFromView(view: ProviderView | ProviderEntry, apiKey = ''): ProviderDraft {
  const format = (ENDPOINT_FORMATS as readonly string[]).includes(view.endpoint_format)
    ? (view.endpoint_format as EndpointFormat)
    : 'openai_chat'
  const full = 'headers' in view ? view : null
  const { chat: [first, ...models], speechOnly } = providerModels(view)
  return {
    id: view.id,
    // The label input is gone, but an already-saved label must round-trip so
    // editing other fields does not silently drop it.
    label: view.label ?? '',
    base_url: view.base_url,
    endpoint_format: format,
    model: first?.id ?? '',
    speech: first?.speech,
    video: first?.video,
    speechOnlyText: speechOnly.join('\n'),
    speech_protocol: full?.speech_protocol,
    api_key: full?.api_key ?? apiKey,
    enabled: view.enabled,
    headers_text: full ? JSON.stringify(full.headers ?? {}, null, 2) : '',
    max_tokens: full?.max_tokens != null ? String(full.max_tokens) : '',
    temperature: full?.temperature != null ? String(full.temperature) : '',
    context_window_tokens: String(first?.context_window_tokens ?? PROVIDER_DEFAULT_CONTEXT_WINDOW),
    supports_vision: first?.supports_vision ?? undefined,
    models
  }
}

export type BuiltEntry = { ok: true; entry: ProviderEntry } | { ok: false; error: string }

/** Validate locally, then map onto the wire shape. Numbers stay strings in the form. */
export function buildEntry(draft: ProviderDraft, editing: boolean): BuiltEntry {
  const id = draft.id.trim()
  const baseUrl = draft.base_url.trim()
  if (!id) return { ok: false, error: translateNow('settings.providerForm.error.idRequired') }
  if (!baseUrl) return { ok: false, error: translateNow('settings.providerForm.error.baseUrlRequired') }
  const models = buildModels(draft)
  if (!models.ok) return models

  const entry: ProviderEntry = {
    id,
    base_url: baseUrl,
    endpoint_format: draft.endpoint_format,
    enabled: draft.enabled,
    headers: {},
    ...models.fields
  }
  // Omission keeps a legacy or partial edit distinct from an explicit reset to auto.
  if (draft.speech_protocol !== undefined) entry.speech_protocol = draft.speech_protocol
  const label = draft.label.trim()
  if (label) entry.label = label

  const apiKey = draft.api_key.trim()
  if (apiKey) entry.api_key = apiKey
  else if (!editing && entry.model) return { ok: false, error: translateNow('settings.providerForm.error.apiKeyRequired') }

  const headers = parseProviderHeaders(draft.headers_text)
  if (!headers.ok) return headers
  entry.headers = headers.headers

  if (draft.max_tokens.trim()) {
    const parsed = Number(draft.max_tokens.trim())
    if (!Number.isFinite(parsed) || parsed <= 0 || !Number.isInteger(parsed)) {
      return { ok: false, error: translateNow('settings.providerForm.error.maxTokensPositive') }
    }
    entry.max_tokens = parsed
  }

  if (draft.temperature.trim()) {
    const parsed = Number(draft.temperature.trim())
    if (!Number.isFinite(parsed) || parsed < 0 || parsed > 2) {
      return { ok: false, error: translateNow('settings.providerForm.error.temperatureRange') }
    }
    entry.temperature = parsed
  }

  return { ok: true, entry }
}

type ModelFields = Pick<ProviderEntry, 'model' | 'models' | 'speech_models' | 'video_models' | 'context_window_tokens' | 'supports_vision'>

/** Each non-empty chat row owns its metadata and may also be selected for dictation. */
function buildModels(draft: ProviderDraft): { ok: true; fields: ModelFields } | { ok: false; error: string } {
  const chat = new Map<string, ProviderModelInventoryItem>()
  const speechOnly = new Set(parsePastedModelIds(draft.speechOnlyText))
  const speech: string[] = []
  const video: string[] = []
  const first = {
    id: draft.model,
    speech: draft.speech,
    video: draft.video,
    context_window_tokens: draft.context_window_tokens.trim() ? Number(draft.context_window_tokens) : undefined,
    supports_vision: draft.supports_vision ?? undefined
  }
  for (const row of [first, ...draft.models]) {
    const id = row.id.trim()
    if (!id) continue
    if (chat.has(id) || speechOnly.has(id)) {
      return { ok: false, error: translateNow('settings.providerForm.error.alreadyAdded', { model: id }) }
    }
    if (row.speech) speech.push(id)
    if (row.video) video.push(id)
    const { context_window_tokens, supports_vision } = row
    if (context_window_tokens !== undefined && (!Number.isSafeInteger(context_window_tokens) || context_window_tokens <= 0)) {
      return { ok: false, error: translateNow('settings.providerForm.error.contextWindowPositive') }
    }
    chat.set(id, { id, context_window_tokens, supports_vision })
  }
  const [primary, ...models] = chat.values()
  if (!primary && speechOnly.size === 0) return { ok: false, error: translateNow('settings.providerForm.error.modelRequired') }
  if (models.length > PROVIDER_MODELS_MAX || speech.length + speechOnly.size > PROVIDER_MODELS_MAX) {
    return { ok: false, error: translateNow('settings.providerForm.error.tooManyModels', { max: PROVIDER_MODELS_MAX }) }
  }
  const fields: ModelFields = { model: primary?.id ?? '', models, speech_models: [...speech, ...speechOnly], video_models: video }
  if (primary?.context_window_tokens !== undefined) fields.context_window_tokens = primary.context_window_tokens
  if (primary?.supports_vision !== undefined) fields.supports_vision = primary.supports_vision
  return { ok: true, fields }
}

/** Removing the first row keeps the next model and its own settings together. */
export function removeFirstModel(draft: ProviderDraft): ProviderDraft {
  const [first, ...models] = draft.models
  return {
    ...draft,
    model: first?.id ?? '',
    speech: first?.speech,
    video: first?.video,
    context_window_tokens: String(first?.context_window_tokens ?? PROVIDER_DEFAULT_CONTEXT_WINDOW),
    supports_vision: first?.supports_vision,
    models
  }
}
