/**
 * Plugin/capability/tool diagnostics surface (`/v1/runtime/*`).
 *
 * Only mapping: the paths live here so no component or hook carries a route of
 * its own (design §7.10.2).
 */
import type {
  PluginEnableRequest,
  PluginHostReport,
  PluginInstallRequest,
  PluginProvisionView,
  PluginUpgradePreview,
  PluginUpgradeRequest,
  PluginUninstallOptions
} from '../../../shared/contracts'
import type { RuntimeToolsReport } from '../../../shared/contracts'
import { del, get, post } from '../../../shared/api/client'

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
  return post<PluginHostReport>('/v1/runtime/plugins/install', { source_path: sourcePath } satisfies PluginInstallRequest)
}

/** Inspect a candidate directory without replacing the installed plugin. */
export function previewPluginUpgrade(id: string, sourcePath: string, signal: AbortSignal): Promise<PluginUpgradePreview> {
  const body: PluginInstallRequest = { source_path: sourcePath }
  return post<PluginUpgradePreview>(`/v1/runtime/plugins/${encodeURIComponent(id)}/upgrade/preview`, body, { signal })
}

/** Apply exactly the reviewed ticket. The host rejects stale previews. */
export function upgradePlugin(id: string, request: PluginUpgradeRequest): Promise<PluginHostReport> {
  return post<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}/upgrade`, request)
}

/** Uninstall the plugin package. Private data removal is an explicit opt-in. */
export function uninstallPlugin(id: string, deleteData = false): Promise<PluginHostReport> {
  const query: PluginUninstallOptions = { delete_data: deleteData }
  return del<PluginHostReport>(`/v1/runtime/plugins/${encodeURIComponent(id)}`, { query })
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
