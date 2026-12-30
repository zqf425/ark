import { get, getResource, post } from '../../../shared/api/client'
import type {
  PluginCenterCatalog, PluginCenterEntry, PluginCenterPreview, PluginCenterConfirm, PluginCenterRequest, PluginHostReport
} from '../../../shared/contracts'
import { isDesktopShell, pickFolder, saveFile } from '../../../shared/desktop'

const root = '/v1/runtime/plugin-center'

function pluginPath(id: string): string {
  if (!id || id === '.' || id.includes('..')) throw new TypeError()
  return root + '/' + encodeURIComponent(id)
}

/** Always use the runtime cache except when the user explicitly requests a refresh. */
export function centerCatalog(refresh: boolean, signal: AbortSignal): Promise<PluginCenterCatalog> {
  return refresh ? post(root + '/refresh', {}, { signal }) : get(root, { signal })
}

export function centerEntry(id: string, revision: string, signal: AbortSignal): Promise<PluginCenterEntry> {
  return get(pluginPath(id), { query: { revision }, signal })
}

export async function centerDocument(id: string, revision: string, kind: 'readme' | 'changelog', signal: AbortSignal) {
  const response = await getResource(pluginPath(id) + '/' + kind, { query: { revision }, signal })
  return response.text()
}

export function centerPreview(id: string, revision: string, signal: AbortSignal): Promise<PluginCenterPreview> {
  return post(pluginPath(id) + '/preview', { revision } satisfies PluginCenterRequest, { signal })
}

export function centerInstall(id: string, request: PluginCenterConfirm): Promise<PluginHostReport> {
  return post(pluginPath(id) + '/install', request)
}

/** A catalog path must refer to a listed raster asset. Only arkd receives a request. */
export async function centerImage(entry: PluginCenterEntry, revision: string, path: string, signal: AbortSignal) {
  if (!(entry.icon === path || entry.screenshots.includes(path)) ||
      !/^(?:icon|screenshots\/[\w.-]+)\.png$/.test(path) || path.includes('..')) throw new TypeError()
  const response = await getResource(pluginPath(entry.id) + '/assets', { query: { revision, path }, signal })
  const blob = await response.blob()
  if (blob.type !== 'image/png' || blob.size > 2_097_152) throw new TypeError()
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result))
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(blob)
  })
}

export async function downloadPackage(entry: PluginCenterEntry, revision: string): Promise<string | null> {
  const desktop = isDesktopShell()
  const folder = desktop ? await pickFolder() : null
  if (desktop && !folder) return null
  const response = await getResource(pluginPath(entry.id) + '/download', { query: { revision } })
  const blob = await response.blob()
  if (blob.size > 16_777_216) throw new TypeError()
  const label = (entry.id + '-' + entry.version).replace(/[^a-zA-Z0-9_.-]/g, '_').slice(0, 150)
  const name = label + (desktop ? '-' + crypto.randomUUID() : '') + '.zip'
  if (folder) {
    await saveFile(folder + '/' + name, new Uint8Array(await blob.arrayBuffer()))
  } else {
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    try {
      link.href = url
      link.download = name
      link.hidden = true
      document.body.append(link)
      link.click()
    } finally {
      link.remove()
      // Keep the blob available while the browser schedules its download.
      window.setTimeout(() => URL.revokeObjectURL(url), 30_000)
    }
  }
  return name
}
