/**
 * Provider draft state and the form→wire builder.
 *
 * Split from ProviderForm.tsx to respect the 1000-line file limit; the
 * component owns only React state, every mapping rule stays here and is
 * unit-testable without a renderer.
 */
import { translateNow } from '../../../shared/i18n/current'
import { parseProviderHeaders } from './ProviderCatalog'
import {
  ENDPOINT_FORMATS,
  type EndpointFormat,
  type ProviderEntry,
  type ProviderModelInventoryItem,
  type ProviderView
} from '../../../shared/contracts'
import { PROVIDER_DEFAULT_CONTEXT_WINDOW, PROVIDER_MODELS_MAX } from '../../../shared/contracts/web-only'

export type ProviderDraft = {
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
  supports_vision: boolean | null
  /** The first editable row can be speech-only. The first chat row becomes the chat default. */
  speech?: boolean
  models: (ProviderModelInventoryItem & { speech?: boolean })[]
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
    supports_vision: null,
    models: []
  }
}

/** Seed from the explicit full edit read. The union keeps the redacted-list
 *  caller compatible, while ProviderEntry preserves every advanced field. */
export function draftFromView(view: ProviderView | ProviderEntry, apiKey = ''): ProviderDraft {
  const format = (ENDPOINT_FORMATS as readonly string[]).includes(view.endpoint_format)
    ? (view.endpoint_format as EndpointFormat)
    : 'openai_chat'
  const full = 'headers' in view ? view : null
  const speech = view.speech_models ?? []
  const speechFirst = !view.model && speech.length > 0
  return {
    id: view.id,
    // The label input is gone, but an already-saved label must round-trip so
    // editing other fields does not silently drop it.
    label: view.label ?? '',
    base_url: view.base_url,
    endpoint_format: format,
    model: speechFirst ? speech[0]! : view.model,
    speech: speechFirst,
    api_key: full?.api_key ?? apiKey,
    enabled: view.enabled,
    headers_text: full ? JSON.stringify(full.headers ?? {}, null, 2) : '',
    max_tokens: full?.max_tokens != null ? String(full.max_tokens) : '',
    temperature: full?.temperature != null ? String(full.temperature) : '',
    context_window_tokens: String(view.context_window_tokens ?? PROVIDER_DEFAULT_CONTEXT_WINDOW),
    supports_vision: view.supports_vision ?? null,
    models: [
      ...(view.models ?? []),
      ...speech.slice(speechFirst ? 1 : 0).map((id) => ({ id, speech: true }))
    ]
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

type ModelFields = Pick<ProviderEntry, 'model' | 'models' | 'speech_models' | 'context_window_tokens' | 'supports_vision'>

/** Keep chat metadata on its own row even if an earlier row changes purpose. */
function buildModels(draft: ProviderDraft): { ok: true; fields: ModelFields } | { ok: false; error: string } {
  const chat = new Map<string, ProviderModelInventoryItem>()
  const speech = new Set<string>()
  const first = {
    id: draft.model,
    speech: draft.speech,
    context_window_tokens: draft.context_window_tokens.trim() ? Number(draft.context_window_tokens) : undefined,
    supports_vision: draft.supports_vision ?? undefined
  }
  for (const row of [first, ...draft.models]) {
    const id = row.id.trim()
    if (!id) continue
    if (row.speech ? chat.has(id) : speech.has(id)) {
      return { ok: false, error: translateNow('settings.providerForm.error.conflictingPurpose', { model: id }) }
    }
    if (row.speech) {
      speech.add(id)
      continue
    }
    if (chat.has(id)) continue
    const { context_window_tokens, supports_vision } = row
    if (context_window_tokens !== undefined && (!Number.isSafeInteger(context_window_tokens) || context_window_tokens <= 0)) {
      return { ok: false, error: translateNow('settings.providerForm.error.contextWindowPositive') }
    }
    chat.set(id, { id, context_window_tokens, supports_vision })
  }
  const [primary, ...models] = chat.values()
  if (!primary && speech.size === 0) return { ok: false, error: translateNow('settings.providerForm.error.modelRequired') }
  if (models.length > PROVIDER_MODELS_MAX || speech.size > PROVIDER_MODELS_MAX) {
    return { ok: false, error: translateNow('settings.providerForm.error.tooManyModels', { max: PROVIDER_MODELS_MAX }) }
  }
  const fields: ModelFields = { model: primary?.id ?? '', models, speech_models: [...speech] }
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
    context_window_tokens: String(first?.context_window_tokens ?? PROVIDER_DEFAULT_CONTEXT_WINDOW),
    supports_vision: first?.supports_vision ?? null,
    models
  }
}
