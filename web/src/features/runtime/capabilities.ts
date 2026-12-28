import { useEffect } from 'react'
import { create } from 'zustand'
import type { CapabilitiesResponse } from '../../shared/contracts'
import { ApiError } from '../../shared/api/client'
import { describeError } from '../../shared/api/error-describe'
import { translateNow } from '../../shared/i18n/current'
import { getCapabilities } from './api/capabilities'

type Capabilities = { data: CapabilitiesResponse | null; error: string | null; legacy: boolean }

const useSnapshot = create<Capabilities>()(() => ({ data: null, error: null, legacy: false }))
let current: AbortController | null = null

/** Supersede the previous read after a host mutation or when a scene becomes visible again. */
export async function refreshCapabilities(): Promise<void> {
  current?.abort()
  const request = new AbortController()
  current = request
  try {
    const data = await getCapabilities(request.signal)
    if (current !== request) return
    const legacy = !data?.catalog
    useSnapshot.setState({ data: legacy ? null : data, error: null, legacy })
  } catch (error) {
    if (current !== request) return
    const legacy = error instanceof ApiError && (error.status === 404 || error.status === 501)
    // A temporary outage must not unmount resident panels with unsaved
    // drafts. A definitive authorization error or an empty catalog still wins.
    const transient = !legacy && (!(error instanceof ApiError) || error.status >= 500 || [408, 429].includes(error.status))
    const message = describeError(error, translateNow)
    if (transient) useSnapshot.setState({ error: message })
    else useSnapshot.setState({ data: null, legacy, error: message })
  } finally {
    if (current === request) current = null
  }
}

/** Settings and Code share one host view. No polling or provider is required. */
export function useCapabilities(): Capabilities {
  const snapshot = useSnapshot()
  useEffect(() => {
    const reload = (): void => { void refreshCapabilities() }
    reload()
    window.addEventListener('focus', reload)
    return () => window.removeEventListener('focus', reload)
  }, [])
  return snapshot
}
