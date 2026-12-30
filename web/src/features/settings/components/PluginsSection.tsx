/**
 * Plugins, capabilities and the built-in tool catalog, plus the enable flow
 * for plugins that declare a `provision` section
 * (requirements/plugin-provisioning.md).
 *
 * State is local: independent GETs, each with its own load/error channel so
 * one failing surface cannot blank the others; a successful enable bumps a
 * refresh key that re-fetches the reports it can change.
 */
import { useEffect, useState } from 'react'
import type {
  PluginHostReport,
  PluginUpgradePreview,
  PluginProvisionView
} from '../../../shared/contracts'
import type { RuntimeToolsReport } from '../../../shared/contracts'
import { useI18n } from '../../../shared/i18n'
import { Button, useToast } from '../../../shared/ui'
import {
  activatePlugin,
  deactivatePlugin,
  enablePlugin,
  getPluginsReport,
  getToolsReport,
  installPlugin,
  reloadPlugin,
  uninstallPlugin,
  upgradePlugin
} from '../api/runtime-plugins-api'
import { refreshCapabilities, useCapabilities } from '../../runtime'
import { appPages, clearPluginStorage, pageTitle } from '../../apps'
import { useViewStore } from '../../shell'
import { pluginError, PluginFolder, PluginUninstallDialog, PluginUpgradeDialog } from './PluginDialogs'
import { PluginCenter } from './center/PluginCenter'
import { Notice, SettingsSection, Skeleton } from './SectionShell'

type Loadable<T> = { data: T | null; error: string | null }

const EMPTY: Loadable<never> = { data: null, error: null }

function useDiagnostics<T>(
  load: (signal: AbortSignal) => Promise<T>,
  deps: readonly unknown[] = []
): Loadable<T> {
  const [state, setState] = useState<Loadable<T>>(EMPTY as Loadable<T>)
  useEffect(() => {
    const controller = new AbortController()
    load(controller.signal)
      .then((data) => {
        if (!controller.signal.aborted) setState({ data, error: null })
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return
        setState({ data: null, error: error instanceof Error ? error.message : String(error) })
      })
    return () => controller.abort()
    // The loader identity is stable per call site; deps only carry refresh keys.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps)
  return state
}

function CardBody({ state, rows }: { state: Loadable<unknown>; rows: number }): JSX.Element | null {
  const { t } = useI18n()
  if (state.error) {
    return (
      <Notice tone="error" title={t('settings.plugins.loadFailed')}>
        {state.error}
      </Notice>
    )
  }
  if (!state.data) return <Skeleton rows={rows} />
  return null
}

function PluginProvisionBlock({
  pluginId,
  initial,
  onChanged
}: {
  pluginId: string
  initial: PluginProvisionView
  onChanged: () => void
}): JSX.Element {
  const { t } = useI18n()
  const [provision, setProvision] = useState(initial)
  useEffect(() => { setProvision(initial) }, [initial])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const stateLabel = (): string => {
    switch (provision.state) {
      case 'enabled':
        return t('settings.plugins.provision.state.enabled')
      case 'needs_install':
        return t('settings.plugins.provision.state.needs_install')
      case 'failed':
        return t('settings.plugins.provision.state.failed')
      default:
        return t('settings.plugins.provision.state.disabled')
    }
  }

  const buttonLabel = (): string => {
    if (busy) return t('settings.plugins.provision.busy')
    switch (provision.state) {
      case 'needs_install':
        return t('settings.plugins.provision.installAndEnable')
      case 'failed':
        return t('settings.plugins.provision.retry')
      case 'enabled':
        return ''
      default:
        return t('settings.plugins.provision.enable')
    }
  }

  const enable = async (): Promise<void> => {
    setBusy(true)
    setError(null)
    try {
      // needs_install means detection already failed once: this click IS the
      // user's consent to run the declared install command.
      setProvision(await enablePlugin(pluginId, { install: provision.state === 'needs_install' }))
      onChanged()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const label = buttonLabel()
  return (
    <div className="ark-settings__stack">
      <p className="ark-settings__hint">
        <span className="ark-chip ark-chip--muted">{stateLabel()}</span>
        {provision.detail ? <span> {provision.detail}</span> : null}
      </p>
      {label !== '' ? (
        <button
          type="button"
          className="ark-linkbtn"
          disabled={busy}
          onClick={() => {
            void enable()
          }}
        >
          {label}
        </button>
      ) : null}
      {error ? <p className="ark-settings__hint">{error}</p> : null}
    </div>
  )
}

function usePluginChanges() {
  const { t } = useI18n()
  const { push } = useToast()
  const [refreshKey, setRefreshKey] = useState(0)
  const [busy, setBusy] = useState<string | null>(null)
  const [actionError, setActionError] = useState<{ label: string; message: string }>()

  function refresh() {
    setRefreshKey((key) => key + 1)
    void refreshCapabilities()
  }

  async function run(label: string, action: () => Promise<PluginHostReport>, done?: () => void) {
    setBusy(label)
    setActionError(undefined)
    try {
      await action()
      done?.()
    } catch (error: unknown) {
      const message = pluginError(error, t, label === 'install')
      setActionError({ label, message })
      push('error', t('settings.plugins.action.failed'), message)
    } finally {
      // Failed mutations can revoke registrations or restore the old package.
      refresh()
      setBusy(null)
    }
  }

  function apply(preview: PluginUpgradePreview, accept: boolean) {
    const { plugin_id: id, kind, ticket, target_version: version } = preview
    void run('upgrade', () => upgradePlugin(id, { ticket, confirm: kind, accept_permissions: accept }), () => {
      push('success', t(`settings.plugins.${kind}.done`, { id, version }))
    })
  }

  function uninstall(id: string, deleteData: boolean) {
    void run('uninstall', () => uninstallPlugin(id, deleteData), () => {
      try {
        if (deleteData) clearPluginStorage(id)
      } catch {
        const message = t('settings.plugins.action.clearFailed', { id })
        setActionError({ label: 'cleanup', message })
        push('error', message)
        return
      }
      push('success', t(deleteData ? 'settings.plugins.action.uninstallCleared' : 'settings.plugins.action.uninstallDone', { id }))
    })
  }
  return { run, refreshKey, refresh, actionError, busy, apply, uninstall }
}

export function PluginsSection(): JSX.Element {
  const { t, locale } = useI18n()
  const { run, refreshKey, refresh, actionError, busy, apply, uninstall } = usePluginChanges()
  const [sourcePath, setSourcePath] = useState('')
  const [pendingUninstall, setPendingUninstall] = useState<string>()
  const [pendingUpgrade, setPendingUpgrade] = useState<string>()
  const capabilities = useCapabilities()
  const pages = appPages(capabilities.data)
  const openApp = useViewStore((s) => s.openApp)
  const plugins = useDiagnostics<PluginHostReport>(getPluginsReport, [refreshKey])
  const tools = useDiagnostics<RuntimeToolsReport>(getToolsReport, [refreshKey])

  return (
    <PluginCenter report={plugins.data} pages={pages} refreshKey={refreshKey} changing={busy !== null} onChanged={refresh}>
      <SettingsSection title={t('settings.plugins.capabilities.title')} desc={t('settings.plugins.capabilities.desc')}>
        <CardBody state={capabilities} rows={2} />
        {capabilities.data ? (
          <div className="ark-settings__tools">
            {capabilities.data.capabilities.map((capability) => (
              <span key={capability} className="ark-chip ark-chip--live">
                {capability}
              </span>
            ))}
          </div>
        ) : null}
        {capabilities.data ? (
          <p className="ark-settings__hint">
            {t('settings.plugins.capabilityCatalog', {
              pages: capabilities.data.catalog.pages.length,
              panels: capabilities.data.catalog.panels.length
            })}
          </p>
        ) : null}
      </SettingsSection>

      <SettingsSection title={t('settings.plugins.install.title')} desc={t('settings.plugins.install.desc')}>
        <div className="ark-settings__stack">
          <p className="ark-settings__hint">{t('settings.plugins.install.required')}</p>
          <PluginFolder id="plugin-install-path" label={t('settings.plugins.install.pathPlaceholder')}
            path={sourcePath} setPath={setSourcePath} disabled={busy !== null}>
            <Button disabled={busy !== null || !sourcePath.trim()}
              onClick={() => void run('install', () => installPlugin(sourcePath.trim()), () => setSourcePath(''))}>
              {busy === 'install' ? t('settings.plugins.install.busy') : t('settings.plugins.install.action')}
            </Button>
          </PluginFolder>
          {actionError?.label === 'install' ? (
            <Notice tone="error" title={t('settings.plugins.install.failed')}>
              {actionError.message}
            </Notice>
          ) : null}
        </div>
      </SettingsSection>

      <SettingsSection title={t('settings.plugins.title')} desc={t('settings.plugins.desc')}>
        {actionError && actionError.label !== 'install' && (
          <Notice tone="error" title={t('settings.plugins.action.failed')}>{actionError.message}</Notice>
        )}
        <CardBody state={plugins} rows={3} />
        {plugins.data ? (
          <>
            {plugins.data.failed.length > 0 || plugins.data.skipped.length > 0 ? (
              <Notice tone="error" title={t('settings.plugins.brokenTitle')}>
                {t('settings.plugins.brokenBody', {
                  failed: plugins.data.failed.join(t('common.listSeparator')) || '—',
                  skipped: plugins.data.skipped.join(t('common.listSeparator')) || '—'
                })}
              </Notice>
            ) : null}
            {plugins.data.plugins.length === 0 ? (
              <p className="ark-settings__hint">{t('settings.plugins.empty')}</p>
            ) : (
              <div className="ark-settings__list">
                {plugins.data.plugins.map((plugin) => (
                  <details key={plugin.id} className="ark-card">
                    <summary className="ark-card__head">
                      <span className="ark-card__name">{plugin.id}</span>
                      <span className="ark-chip ark-chip--muted">{plugin.kind}</span>
                      <span className="ark-card__meta">
                        v{plugin.version}
                      </span>
                      {pages.filter((page) => plugin.pages.includes(page.id)).map((page) => (
                        <Button key={page.id} size="sm" disabled={busy !== null} onClick={(event) => {
                          event.preventDefault()
                          openApp(page.id)
                        }}>
                          {t('settings.plugins.action.open', { title: pageTitle(page, locale) })}
                        </Button>
                      ))}
                    </summary>
                    <div className="ark-settings__stack">
                      <p className="ark-settings__hint">
                        {t('settings.plugins.contributions', {
                          pages: plugin.pages.length,
                          panels: plugin.panels.length,
                          tools: plugin.tools.length
                        })}
                      </p>
                      {plugin.pages.length > 0 ? (
                        <p className="ark-settings__code">{plugin.pages.join(t('common.listSeparator'))}</p>
                      ) : null}
                      {plugin.panels.length > 0 ? (
                        <p className="ark-settings__code">{plugin.panels.join(t('common.listSeparator'))}</p>
                      ) : null}
                      {plugin.tools.length > 0 ? (
                        <p className="ark-settings__code">{plugin.tools.join(t('common.listSeparator'))}</p>
                      ) : null}
                      <div className="ark-settings__row">
                        <Button size="sm" disabled={busy !== null} onClick={() => setPendingUpgrade(plugin.id)}>
                          {t('settings.plugins.action.upgrade')}
                        </Button>
                        <Button
                          size="sm"
                          disabled={busy !== null}
                          onClick={() => void run(`reload:${plugin.id}`, () => reloadPlugin(plugin.id))}
                        >
                          {t('settings.plugins.action.reload')}
                        </Button>
                        <Button
                          size="sm"
                          disabled={busy !== null}
                          onClick={() => void run(`deactivate:${plugin.id}`, () => deactivatePlugin(plugin.id))}
                        >
                          {t('settings.plugins.action.deactivate')}
                        </Button>
                        <Button
                          size="sm"
                          variant="danger"
                          disabled={busy !== null}
                          onClick={() => setPendingUninstall(plugin.id)}
                        >
                          {t('settings.plugins.action.uninstall')}
                        </Button>
                      </div>
                      {plugin.provision ? (
                        <PluginProvisionBlock
                          pluginId={plugin.id}
                          initial={plugin.provision}
                          onChanged={refresh}
                        />
                      ) : null}
                    </div>
                  </details>
                ))}
              </div>
            )}
          </>
        ) : null}
      </SettingsSection>

      {plugins.data && plugins.data.disabled.length > 0 ? (
        <SettingsSection
          title={t('settings.plugins.disabled.title')}
          desc={t('settings.plugins.disabled.desc')}
        >
          <div className="ark-settings__list">
            {plugins.data.disabled.map((id) => (
              <div key={id} className="ark-card">
                <div className="ark-card__head">
                  <span className="ark-card__name">{id}</span>
                  <span className="ark-chip ark-chip--muted">{t('settings.plugins.action.deactivate')}</span>
                  <div className="ark-settings__row">
                    <Button size="sm" disabled={busy !== null} onClick={() => setPendingUpgrade(id)}>
                      {t('settings.plugins.action.upgrade')}
                    </Button>
                    <Button
                      size="sm"
                      disabled={busy !== null}
                      onClick={() => void run(`activate:${id}`, () => activatePlugin(id))}
                    >
                      {t('settings.plugins.action.activate')}
                    </Button>
                    <Button
                      size="sm"
                      variant="danger"
                      disabled={busy !== null}
                      onClick={() => setPendingUninstall(id)}
                    >
                      {t('settings.plugins.action.uninstall')}
                    </Button>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </SettingsSection>
      ) : null}

      <SettingsSection title={t('settings.plugins.tools.title')} desc={t('settings.plugins.tools.desc')}>
        <CardBody state={tools} rows={3} />
        {tools.data ? (
          <>
            <p className="ark-settings__hint">
              {t('settings.plugins.toolsCount', { count: tools.data.tools.length, version: tools.data.version })}
            </p>
            <div className="ark-settings__list">
              {tools.data.tools.map((tool) => (
                <details key={tool.name} className="ark-card">
                  <summary className="ark-card__head">
                    <span className="ark-card__name ark-settings__code">{tool.name}</span>
                  </summary>
                  <pre className="ark-tool__output">{JSON.stringify(tool.schema, null, 2)}</pre>
                </details>
              ))}
            </div>
          </>
        ) : null}
      </SettingsSection>

      {pendingUpgrade && (
        <PluginUpgradeDialog id={pendingUpgrade}
          onCancel={() => setPendingUpgrade(undefined)}
          onApply={(preview, accept) => {
            setPendingUpgrade(undefined)
            apply(preview, accept)
          }}
        />
      )}
      {pendingUninstall && (
        <PluginUninstallDialog id={pendingUninstall} onResolve={(confirmed, deleteData) => {
          setPendingUninstall(undefined)
          if (confirmed) uninstall(pendingUninstall, deleteData)
        }} />
      )}
    </PluginCenter>
  )
}
