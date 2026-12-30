import { useEffect, useRef, useState, type ReactNode } from 'react'
import { ApiError } from '../../../shared/api/client'
import { describeError, type Translator } from '../../../shared/api/error-describe'
import type { PluginCenterAction, PluginCenterPreview, PluginUpgradePreview } from '../../../shared/contracts'
import { isDesktopShell, pickFolder } from '../../../shared/desktop'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { Button, ConfirmDialog, Icon } from '../../../shared/ui'
import { CheckField, TextField } from '../../../shared/ui/Field'
import { permissionNames } from '../../apps'
import { refreshCapabilities } from '../../runtime'
import { previewPluginUpgrade } from '../api/runtime-plugins-api'
import { KeyValue, Notice } from './SectionShell'
import './plugin-dialogs.css'

export const confirmation: Record<PluginCenterAction, MessageKey> = {
  install: 'center.install',
  upgrade: 'settings.plugins.upgrade.confirm',
  reinstall: 'settings.plugins.reinstall.confirm',
  downgrade: 'settings.plugins.downgrade.confirm'
}

const reasons = new Map<string, MessageKey>([
  ['plugin_center_offline', 'center.offline'],
  ['plugin_center_invalid', 'center.invalid'],
  ['plugin_center_stale', 'center.mismatch'],
  ['plugin_center_incompatible', 'center.incompatible'],
  ['plugin_upgrade_rolled_back', 'settings.plugins.upgrade.rolledBack'],
  ['plugin_upgrade_stale', 'settings.plugins.upgrade.stale'],
  ['plugin_upgrade_recovery_required', 'settings.plugins.upgrade.recovery']
])

const grantNames = new Map<string, MessageKey>([
  ['capability:ui_page', 'settings.plugins.grant.page'],
  ['capability:ui_panel', 'settings.plugins.grant.panel'],
  ['capability:tool', 'settings.plugins.grant.tool'],
  ['capability', 'settings.plugins.grant.capability'],
  ['agent.action', 'settings.plugins.grant.action'],
  ['agent.tool', 'settings.plugins.grant.agentTool'],
  ['http.allow', 'settings.plugins.grant.domain'],
  ['http.tool', 'settings.plugins.grant.httpTool'],
  ['http.request', 'settings.plugins.grant.httpRequest'],
  ['http.credential', 'settings.plugins.grant.credential'],
  ['mcp.consume', 'settings.plugins.grant.consume'],
  ['mcp.expose', 'settings.plugins.grant.expose'],
  ['provision.commands', 'settings.plugins.grant.commands'],
  ['provision.server', 'settings.plugins.grant.server'],
  ['provision.tools', 'settings.plugins.grant.serverTool'],
  ['provision.tools:*', 'settings.plugins.grant.allTools']
])

export function PermissionList({ values }: { values: string[] }): JSX.Element {
  const { t } = useI18n()
  if (!values.length) return <>{t('common.none')}</>
  return (
    <ul className="ark-plugin-grants">
      {values.map((value) => {
        const label = /^agent\.tool:[^:]+:web_search$/.test(value)
          ? 'settings.plugins.grant.search'
          : permissionNames.get(value) ?? grantNames.get(value) ?? grantNames.get(value.split(':')[0]!)
        return (
          <li key={value}>
            {label && t(label)}
            <code><bdi>{value}</bdi></code>
          </li>
        )
      })}
    </ul>
  )
}

export function pluginError(error: unknown, t: Translator, installing = false): string {
  const message = describeError(error, t)
  if (!(error instanceof ApiError)) return message
  const reason = installing && error.status === 409 ? 'settings.plugins.install.exists' : reasons.get(error.detail ?? '')
  return [reason && t(reason), message, error.detail].filter(Boolean).join(' ')
}

type FolderProps = {
  id: string
  label: string
  path: string
  setPath: (path: string) => void
  disabled: boolean
  children?: ReactNode
}

/** Both install and upgrade accept a path typed or pasted into the same editable field. */
export function PluginFolder({ id, label, path, setPath, disabled, children }: FolderProps): JSX.Element {
  const { t } = useI18n()
  const [picking, setPicking] = useState(false)
  const [error, setError] = useState<string>()
  async function browse() {
    setPicking(true)
    setError(undefined)
    try {
      const folder = await pickFolder()
      if (folder) setPath(folder)
    } catch (error) {
      setError(describeError(error, t))
    } finally {
      setPicking(false)
    }
  }
  return (
    <>
      <div className="ark-settings__row ark-plugin-folder">
        <TextField id={id} label={label} value={path} disabled={disabled || picking}
          placeholder={t('settings.plugins.install.pathPlaceholder')} onChange={setPath} />
        {isDesktopShell() && (
          <Button disabled={disabled || picking} onClick={() => void browse()}>
            <Icon name="folder" size={14} /> {t('settings.plugins.install.browse')}
          </Button>
        )}
        {children}
      </div>
      {error && <Notice tone="error">{error}</Notice>}
    </>
  )
}

export function UpgradeDetails({ preview, path }: { preview: PluginUpgradePreview | PluginCenterPreview; path: string }): JSX.Element {
  const { t } = useI18n()
  const source = 'revision' in preview ? [
    { key: t('center.source'), value: <bdi>{path}</bdi> },
    { key: t('center.revision'), value: <code>{preview.revision}</code> },
    { key: t('center.hash'), value: <code>{preview.sha256}</code> }
  ] : [{ key: t('settings.plugins.upgrade.path'), value: <bdi>{path}</bdi> }]
  return (
    <>
      <KeyValue rows={[
        ...source,
        { key: t('settings.plugins.upgrade.current'), value: preview.current_version ?? t('common.none') },
        { key: t('settings.plugins.upgrade.target'), value: preview.target_version },
        { key: t('settings.plugins.upgrade.added'), value: <PermissionList values={preview.added_permissions} /> },
        { key: t('settings.plugins.upgrade.removed'), value: <PermissionList values={preview.removed_permissions} /> }
      ]} />
      <p className="ark-settings__hint">{t(preview.kind === 'install' ? 'center.installHint' : 'settings.plugins.upgrade.keepData')}</p>
      {preview.disabled && <strong>{t('settings.plugins.upgrade.keepDisabled')}</strong>}
    </>
  )
}

type UpgradeProps = {
  id: string
  onCancel: () => void
  onApply: (preview: PluginUpgradePreview, accept: boolean) => void
}

export function PluginUpgradeDialog({ id, onCancel, onApply }: UpgradeProps): JSX.Element {
  const { t } = useI18n()
  const [path, setPath] = useState('')
  const [preview, setPreview] = useState<PluginUpgradePreview>()
  const [error, setError] = useState<string>()
  const [checking, setChecking] = useState(false)
  const [accept, setAccept] = useState(false)
  const [older, setOlder] = useState(false)
  const request = useRef<AbortController>()
  useEffect(() => () => request.current?.abort(), [])

  async function inspect() {
    if (request.current) return
    const controller = new AbortController()
    request.current = controller
    setChecking(true)
    setError(undefined)
    void refreshCapabilities()
    try {
      const next = await previewPluginUpgrade(id, path.trim(), controller.signal)
      if (next.plugin_id !== id || !Object.hasOwn(confirmation, next.kind) || !next.current_version) {
        throw new Error(t('settings.plugins.upgrade.stale'))
      }
      if (!controller.signal.aborted) setPreview(next)
    } catch (error) {
      if (!controller.signal.aborted) setError(pluginError(error, t))
    } finally {
      request.current = undefined
      if (!controller.signal.aborted) setChecking(false)
    }
  }

  const added = Boolean(preview?.added_permissions.length)
  const downgrade = preview?.kind === 'downgrade'
  const blocked = checking || !path.trim() || (added && !accept) || (downgrade && !older)
  return (
    <div className="ark-plugin-dialog">
      <ConfirmDialog
        key={preview?.ticket ?? 'choose'}
        title={preview ? t(confirmation[preview.kind]) : t('settings.plugins.upgrade.choose', { id })}
        detail={preview ? id : t('settings.plugins.upgrade.hint')}
        confirmVariant={downgrade ? 'danger' : 'primary'}
        confirmLabel={preview ? t(confirmation[preview.kind]) : t(checking ? 'common.working' : 'settings.plugins.upgrade.preview')}
        confirmDisabled={blocked}
        cancelLabel={t('common.cancel')}
        onResolve={(confirmed) => {
          if (!confirmed) return onCancel()
          if (blocked) return
          if (preview) onApply(preview, accept)
          else void inspect()
        }}
      >
        {preview ? (
          <>
            <UpgradeDetails preview={preview} path={path.trim()} />
            {added && <CheckField label={t('settings.plugins.upgrade.accept')} checked={accept} onChange={setAccept} />}
            {downgrade && <CheckField label={t('settings.plugins.upgrade.older')} checked={older} onChange={setOlder} />}
          </>
        ) : (
          <PluginFolder id="plugin-upgrade-path" label={t('settings.plugins.upgrade.path')}
            path={path} setPath={setPath} disabled={checking} />
        )}
        {error && <Notice tone="error" title={t('settings.plugins.upgrade.previewFailed')}>{error}</Notice>}
      </ConfirmDialog>
    </div>
  )
}

export function PluginUninstallDialog({ id, onResolve }: {
  id: string
  onResolve: (confirmed: boolean, deleteData: boolean) => void
}): JSX.Element {
  const { t } = useI18n()
  const [deleteData, setDeleteData] = useState(false)
  return (
    <div className="ark-plugin-dialog">
      <ConfirmDialog
        title={t('settings.plugins.action.uninstall')}
        detail={t('settings.plugins.action.uninstallConfirm', { id })}
        confirmLabel={t('settings.plugins.action.uninstall')}
        cancelLabel={t('common.cancel')}
        onResolve={(confirmed) => onResolve(confirmed, deleteData)}
      >
        <CheckField label={t('settings.plugins.action.deleteData')} checked={deleteData} onChange={setDeleteData} />
        {deleteData && <Notice>{t('settings.plugins.action.deleteScope')}</Notice>}
      </ConfirmDialog>
    </div>
  )
}
