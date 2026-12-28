import type { CapabilitiesResponse } from '../../../shared/contracts'
import { get } from '../../../shared/api/client'

/** Current host capabilities and its filtered page/panel catalog. */
export function getCapabilities(signal: AbortSignal): Promise<CapabilitiesResponse> {
  return get<CapabilitiesResponse>('/v1/runtime/capabilities', { signal })
}
