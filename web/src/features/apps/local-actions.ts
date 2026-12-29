import { isDesktopShell, pickFolder, saveFile } from '../../shared/desktop'

const DOS_DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])\./i
const SAFE_FILE = /^[\w\u4e00-\u9fff-][\w.\u4e00-\u9fff-]*\.(?:txt|yaml|yml|json|conf)$/i

/** Never accept a directory, device, alternate stream or executable extension. */
export function exportName(filename: unknown): string {
  if (typeof filename !== 'string' || !SAFE_FILE.test(filename) || filename.length > 100 ||
      DOS_DEVICE.test(filename) || filename.includes('..')) throw new TypeError()
  // The desktop save bridge unconditionally overwrites a chosen path.
  return isDesktopShell() ? filename.replace(/\.[^.]+$/, (suffix) => '-' + crypto.randomUUID() + suffix) : filename
}

export function textBytes(value: unknown): Uint8Array {
  if (typeof value !== 'string' || !value || value.length > 2_097_152) throw new TypeError()
  const bytes = new TextEncoder().encode(value)
  if (bytes.length > 2_097_152) throw new TypeError()
  return bytes
}

export async function exportFile(filename: string, bytes: Uint8Array, check: () => Promise<void>): Promise<boolean> {
  if (isDesktopShell()) {
    const folder = await pickFolder()
    if (!folder) return false
    await check()
    await saveFile(folder + '/' + filename, bytes)
    return true
  }
  const url = URL.createObjectURL(new Blob([bytes], { type: 'text/plain;charset=utf-8' }))
  try {
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = filename
    anchor.click()
    return true
  } finally {
    URL.revokeObjectURL(url)
  }
}

const STORAGE_PREFIX = 'ark.app.'

function bucketKey(plugin: string, page: string): string {
  return STORAGE_PREFIX + JSON.stringify([plugin, page])
}

/** Remove only this plugin's own page buckets, including pages retired in prior versions. */
export function clearPluginStorage(plugin: string): void {
  const owned: string[] = []
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i)
    if (!key?.startsWith(STORAGE_PREFIX)) continue
    try {
      const pair: unknown = JSON.parse(key.slice(STORAGE_PREFIX.length))
      if (Array.isArray(pair) && typeof pair[1] === 'string' && key === bucketKey(plugin, pair[1])) owned.push(key)
    } catch {
      // A malformed or foreign key does not identify a plugin-owned bucket.
    }
  }
  for (const key of owned) localStorage.removeItem(key)
}

/** One capped JSON object per plugin and page. No ambient storage access from the iframe. */
export function privateStorage(plugin: string, page: string, key: unknown, write: boolean, value: unknown): string | null {
  if (typeof key !== 'string' || !/^[a-zA-Z0-9._-]{1,64}$/.test(key)) throw new TypeError()
  const bucket = bucketKey(plugin, page)
  const entries = new Map<string, string>(Object.entries(JSON.parse(localStorage.getItem(bucket) ?? '{}')))
  if (!write) return entries.get(key) ?? null
  if (typeof value !== 'string' || value.length > 65_536) throw new TypeError()
  entries.set(key, value)
  const next = JSON.stringify(Object.fromEntries(entries))
  if (next.length > 65_536) throw new TypeError()
  localStorage.setItem(bucket, next)
  return null
}
