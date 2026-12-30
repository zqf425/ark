import { useEffect, useRef, useState } from 'react'
import type { PluginCenterCatalog, PluginCenterEntry, PluginCenterPreview } from '../../../../shared/contracts'
import { useMounted } from '../../../../shared/api/use-mounted'
import { useI18n } from '../../../../shared/i18n'
import { useToast } from '../../../../shared/ui'
import { centerCatalog, centerInstall, centerPreview, downloadPackage } from '../../api/plugin-center-api'
import { confirmation, pluginError } from '../PluginDialogs'

type Review = { entry: PluginCenterEntry; preview: PluginCenterPreview }

/** Share the host's cached catalog across tabs. Never overwrite usable data on a failed refresh. */
function useCatalog(refreshKey: number) {
  const { t } = useI18n()
  const [catalog, setCatalog] = useState<PluginCenterCatalog>()
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const request = useRef<AbortController>()
  const attempted = useRef(false)

  async function load(force = true) {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setLoading(true)
    setError('')
    try {
      const data = await centerCatalog(force, controller.signal)
      if (controller.signal.aborted) return
      setCatalog(data)
      if (data.stale && !force && !attempted.current) {
        attempted.current = true
        void load(true)
      }
    } catch (reason) {
      if (!controller.signal.aborted) setError(pluginError(reason, t))
    } finally {
      if (!controller.signal.aborted) setLoading(false)
    }
  }
  useEffect(() => {
    void load(false)
    return () => request.current?.abort()
  }, [refreshKey])
  return { catalog, error, loading, load }
}

/** Separate cancellable inspection from a committed mutation which can outlive the settings view. */
export function useCenter(refreshKey: number, onChanged: () => void) {
  const { catalog, error, loading, load } = useCatalog(refreshKey)
  const { t } = useI18n()
  const { push } = useToast()
  const mounted = useMounted()
  const [review, setReview] = useState<Review>()
  const [busy, setBusy] = useState('')
  const [failure, setFailure] = useState('')
  const request = useRef<AbortController>()
  useEffect(() => () => request.current?.abort(), [])

  async function run(entry: PluginCenterEntry, action: () => Promise<void>) {
    if (busy) return
    setBusy(entry.name)
    setFailure('')
    try {
      await action()
    } catch (reason) {
      if (mounted.current) setFailure(pluginError(reason, t))
    } finally {
      if (mounted.current) setBusy('')
    }
  }

  function inspect(entry: PluginCenterEntry) {
    if (!catalog || !entry.compatible) return
    const controller = new AbortController()
    request.current = controller
    void run(entry, async () => {
      const preview = await centerPreview(entry.id, catalog.revision, controller.signal)
      if (controller.signal.aborted) return
      if (entry.id !== preview.plugin_id || entry.sha256 !== preview.sha256 ||
          entry.version !== preview.target_version || catalog.revision !== preview.revision ||
          !Object.hasOwn(confirmation, preview.kind)) throw new Error(t('center.mismatch'))
      setReview({ entry, preview })
    })
  }

  function confirm(accept: boolean) {
    if (!review) return
    const { entry, preview } = review
    setReview(undefined)
    void run(entry, async () => {
      try {
        await centerInstall(entry.id, { ticket: preview.ticket, confirm: preview.kind, accept_permissions: accept })
        push('success', t('center.verified', { name: entry.name, version: preview.target_version }))
      } finally {
        onChanged()
      }
    })
  }

  function download(entry: PluginCenterEntry) {
    if (!catalog) return
    void run(entry, async () => {
      const file = await downloadPackage(entry, catalog.revision)
      if (file) push('success', t('center.saved', { file }))
    })
  }

  function refresh() {
    setFailure('')
    setReview(undefined)
    void load()
  }

  return { catalog, error, loading, refresh, review, busy, failure, inspect, download, confirm, cancel: () => setReview(undefined) }
}
