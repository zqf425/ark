/**
 * Provider surface (`/v1/runtime/providers`).
 *
 * Every mutate call answers with the full list, so the UI never has to guess
 * the new `default_provider_id` / `active_provider_id`.
 */
import type {
  ProviderContextWindow,
  ProviderEntry,
  ProviderListResponse,
  ProviderModelCatalogRequest,
  ProviderModelCatalogResponse,
  ProviderTestRequest,
  ProviderTestResponse,
  ProviderUpsertRequest,
  SpeechModelSelection
} from '../../../shared/contracts'
import { del, get, post } from '../../../shared/api/client'

/** `GET /v1/runtime/providers`. */
export function listProviders(signal?: AbortSignal): Promise<ProviderListResponse> {
  return get<ProviderListResponse>('/v1/runtime/providers', signal ? { signal } : {})
}

/**
 * `GET /v1/runtime/providers/context-window` — the context meter's numbers for
 * one *effective model*. The query mirrors a turn's `resolve_for_model`:
 * omit both keys for the default provider and its pinned/stored model, or pass
 * the thread's override pair verbatim. `null` provider/model mean unset.
 */
export function getProviderContextWindow(
  providerId: string | null,
  model: string | null,
  signal?: AbortSignal
): Promise<ProviderContextWindow> {
  return get<ProviderContextWindow>('/v1/runtime/providers/context-window', {
    query: { provider_id: providerId, model },
    ...(signal ? { signal } : {})
  })
}

/** `GET /v1/runtime/providers/{id}` — full editable entry, including the stored key. */
export function getProvider(providerId: string): Promise<ProviderEntry> {
  return get<ProviderEntry>(`/v1/runtime/providers/${encodeURIComponent(providerId)}`)
}

/** `POST /v1/runtime/providers` — create or replace one entry by id. */
export function upsertProvider(request: ProviderUpsertRequest): Promise<ProviderListResponse> {
  return post<ProviderListResponse>('/v1/runtime/providers', request)
}

/** `DELETE /v1/runtime/providers/{id}`. */
export function deleteProvider(providerId: string): Promise<ProviderListResponse> {
  return del<ProviderListResponse>(`/v1/runtime/providers/${encodeURIComponent(providerId)}`)
}

/**
 * `POST /v1/runtime/providers/{id}/default`. The optional model pins one of
 * that provider's models as the default; omitting it keeps the provider's
 * stored `model`.
 */
export function setDefaultProvider(providerId: string, model?: string): Promise<ProviderListResponse> {
  return post<ProviderListResponse>(`/v1/runtime/providers/${encodeURIComponent(providerId)}/default`, {
    model: model?.trim() ? model.trim() : null
  })
}

/** Persist a provider/model pair or JSON null for system dictation, returning the updated list. */
export function setDefaultSpeechModel(selection: SpeechModelSelection | null): Promise<ProviderListResponse> {
  return post<ProviderListResponse>('/v1/runtime/default-speech-model', selection)
}

/** `POST /v1/runtime/providers/test` — probe a stored id or an unsaved entry. */
export function testProvider(request: ProviderTestRequest): Promise<ProviderTestResponse> {
  return post<ProviderTestResponse>('/v1/runtime/providers/test', request)
}

/** `POST /v1/runtime/providers/models` — explicit provider catalog discovery. */
export function listProviderModels(request: ProviderModelCatalogRequest): Promise<ProviderModelCatalogResponse> {
  return post<ProviderModelCatalogResponse>('/v1/runtime/providers/models', request)
}
