/**
 * Plugin/capability/tool diagnostics surface (`/v1/runtime/*`).
 *
 * Only mapping: the paths live here so no component or hook carries a route of
 * its own (design §7.10.2). The tools report is intentionally the web-only
 * view type: the runtime route still answers unmodelled JSON.
 */
import type {
  CapabilitiesResponse,
  PluginEnableRequest,
  PluginHostReport,
  PluginProvisionView
} from '../../../shared/contracts'
import type { RuntimeToolsReport } from '../../../shared/contracts/web-only'
import { del, get, post } from '../../../shared/api/client'

/** `GET /v1/runtime/capabilities`. */
export function getCapabilities(signal?: AbortSignal): Promise<CapabilitiesResponse> {
  return get<CapabilitiesResponse>('/v1/runtime/capabilities', signal ? { signal } : {})
}

/** `GET /v1/runtime/plugins`. */
export function getPluginsReport(signal?: AbortSignal): Promise<PluginHostReport> {
  return get<PluginHostReport>('/v1/runtime/plugins', signal ? { signal } : {})
}

/** `GET /v1/runtime/tools` — the built-in tool registry snapshot. */
export function getToolsReport(signal?: AbortSignal): Promise<RuntimeToolsReport> {
  return get<RuntimeToolsReport>('/v1/runtime/tools', signal ? { signal } : {})
}

/** `GET /v1/runtime/plugins/{id}/provision` — enable-flow state of one plugin. */
export function getPluginProvision(
  id: string,
  signal?: AbortSignal
): Promise<PluginProvisionView> {
  return get<PluginProvisionView>(
    `/v1/runtime/plugins/${encodeURIComponent(id)}/provision`,
    signal ? { signal } : {}
  )
}

/** `POST /v1/runtime/plugins/{id}/enable` — detect, optionally install, register MCP. */
export function enablePlugin(
  id: string,
  request: PluginEnableRequest
): Promise<PluginProvisionView> {
  return post<PluginProvisionView>(`/v1/runtime/plugins/${encodeURIComponent(id)}/enable`, request)
}

/** `POST /v1/runtime/plugins/install` — copy a plugin directory in and load it. */
export function installPlugin(sourcePath: string): Promise<PluginHostReport> {
  return post<PluginHostReport>('/v1/runtime/plugins/install', { source_path: sourcePath })
}

/** `DELETE /v1/runtime/plugins/{id}` — unregister and delete the directory. */
export function uninstallPlugin(id: string): Promise<PluginHostReport> {
  return del<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}`)
}

/** `POST /v1/runtime/plugins/{id}/reload` — re-read the directory. */
export function reloadPlugin(id: string): Promise<PluginHostReport> {
  return post<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}/reload`, {})
}

/** `POST /v1/runtime/plugins/{id}/activate` — clear the disabled marker. */
export function activatePlugin(id: string): Promise<PluginHostReport> {
  return post<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}/activate`, {})
}

/** `POST /v1/runtime/plugins/{id}/deactivate` — write the disabled marker. */
export function deactivatePlugin(id: string): Promise<PluginHostReport> {
  return post<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}/deactivate`, {})
}
