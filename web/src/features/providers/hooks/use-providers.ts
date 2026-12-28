/**
 * Provider list lifecycle (v1 routes).
 *
 * Every mutate endpoint answers with the full list, so this hook folds the
 * response straight back into state instead of re-fetching. `active` is the
 * provider the loop is actually using; `default` is only the configured one.
 */
import { useCallback, useEffect, useState } from 'react'
import { create } from 'zustand'
import { refreshCapabilities } from '../../runtime'
import type {
  LoadStatus,
  ProviderEntry,
  ProviderListResponse,
  ProviderModelCatalogRequest,
  ProviderModelCatalogResponse,
  ProviderTestRequest,
  ProviderTestResponse,
  ProviderUpsertRequest,
  ProviderView,
  SpeechModelSelection
} from '../../../shared/contracts'
import { deleteProvider, getProvider, listProviderModels, listProviders, setDefaultProvider, setDefaultSpeechModel, testProvider, upsertProvider } from '../api/providers-api'
import { useMounted } from '../../../shared/api/use-mounted'
import { attempt, describeApiError, type Outcome } from '../../../shared/api/outcome'

export type ProvidersApi = {
  providers: ProviderView[]
  defaultProviderId: string | null
  /** Model pinned for the default provider; null means its stored `model`. */
  defaultModel: string | null
  defaultSpeechModel: SpeechModelSelection | null
  activeProviderId: string | null
  status: LoadStatus
  error: string | null
  /** Non-null while a mutation runs; the value names the row being changed. */
  busy: string | null
  /**
   * True only while a model-catalog query runs. Kept apart from `busy` because
   * discovery is a read of the *remote* provider: it must not lock the settings
   * form's inputs or make the save button claim it is saving.
   */
  catalogBusy: boolean
  refresh: () => Promise<void>
  /** Full editable entry for one saved provider; only the edit form calls it. */
  get: (providerId: string) => Promise<Outcome<ProviderEntry>>
  upsert: (request: ProviderUpsertRequest) => Promise<Outcome<ProviderListResponse>>
  remove: (providerId: string) => Promise<Outcome<ProviderListResponse>>
  setDefault: (providerId: string, model?: string) => Promise<Outcome<ProviderListResponse>>
  setDefaultSpeechModel: (selection: SpeechModelSelection | null) => Promise<Outcome<ProviderListResponse>>
  test: (request: ProviderTestRequest) => Promise<Outcome<ProviderTestResponse>>
  models: (request: ProviderModelCatalogRequest) => Promise<Outcome<ProviderModelCatalogResponse>>
}

type Directory = Pick<ProvidersApi,
  'providers' | 'defaultProviderId' | 'defaultModel' | 'defaultSpeechModel' | 'activeProviderId' | 'status' | 'error'>

// Only the redacted list is shared. Editable entries and remote catalog
// queries stay local to the settings form that requested them.
const useDirectory = create<Directory>()(() => ({
  providers: [], defaultProviderId: null, defaultModel: null, defaultSpeechModel: null,
  activeProviderId: null, status: 'idle', error: null
}))
let pending: Promise<void> | undefined

function publish(response: ProviderListResponse): void {
  pending = undefined
  useDirectory.setState({
    providers: response.providers ?? [],
    defaultProviderId: response.default_provider_id ?? null,
    defaultModel: response.default_model ?? null,
    defaultSpeechModel: response.default_speech_model ?? null,
    activeProviderId: response.active_provider_id ?? null,
    status: 'ready',
    error: null
  })
}

function refresh(): Promise<void> {
  if (pending) return pending
  if (useDirectory.getState().status !== 'ready') useDirectory.setState({ status: 'loading' })
  const request = listProviders().then((response) => {
    if (pending === request) publish(response)
  }).catch((error: unknown) => {
    if (pending !== request) return
    pending = undefined
    useDirectory.setState({ status: 'error', error: describeApiError(error).message })
  })
  pending = request
  return request
}

/** Subscribe to the host directory while keeping editing and test operations local. */
export function useProviders(): ProvidersApi {
  const directory = useDirectory()
  const [busy, setBusy] = useState<string | null>(null)
  const [catalogBusy, setCatalogBusy] = useState(false)
  const mounted = useMounted()

  const mutate = useCallback(
    async (key: string, run: () => Promise<ProviderListResponse>): Promise<Outcome<ProviderListResponse>> => {
      setBusy(key)
      const outcome = await attempt(run)
      if (outcome.ok) {
        publish(outcome.value)
        void refreshCapabilities()
      }
      if (mounted.current) setBusy(null)
      return outcome
    },
    []
  )

  /** An edit read must not mark the table busy: it is a local form seed. */
  const get = useCallback(async (providerId: string): Promise<Outcome<ProviderEntry>> => {
    return attempt(() => getProvider(providerId))
  }, [])

  const upsert = useCallback(
    (request: ProviderUpsertRequest) => mutate(`save:${request.id}`, () => upsertProvider(request)),
    [mutate]
  )
  const remove = useCallback(
    (providerId: string) => mutate(`delete:${providerId}`, () => deleteProvider(providerId)),
    [mutate]
  )
  const setDefault = useCallback(
    (providerId: string, model?: string) =>
      mutate(`default:${providerId}`, () => setDefaultProvider(providerId, model)),
    [mutate]
  )
  const setSpeechDefault = useCallback(
    (selection: SpeechModelSelection | null) =>
      mutate('default-speech-model', () => setDefaultSpeechModel(selection)),
    [mutate]
  )
  const test = useCallback(async (request: ProviderTestRequest) => {
    setBusy(`test:${request.provider_id ?? request.entry?.id ?? 'draft'}`)
    const outcome = await attempt(() => testProvider(request))
    if (mounted.current) setBusy(null)
    return outcome
  }, [])
  const models = useCallback(async (request: ProviderModelCatalogRequest) => {
    setCatalogBusy(true)
    const outcome = await attempt(() => listProviderModels(request))
    if (mounted.current) setCatalogBusy(false)
    return outcome
  }, [])

  useEffect(() => {
    void refresh()
  }, [])

  return {
    ...directory, busy, catalogBusy,
    refresh, get, upsert, remove, setDefault, setDefaultSpeechModel: setSpeechDefault, test, models
  }
}
