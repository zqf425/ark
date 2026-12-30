import { useState, type ReactNode } from 'react'
import type { PageSpec, PluginCenterEntry, PluginHostReport } from '../../../../shared/contracts'
import { useI18n } from '../../../../shared/i18n'
import { Button, ConfirmDialog, EmptyState, Icon, Tabs } from '../../../../shared/ui'
import { CheckField } from '../../../../shared/ui/Field'
import { useViewStore } from '../../../shell'
import { confirmation, UpgradeDetails } from '../PluginDialogs'
import { Notice, Skeleton } from '../SectionShell'
import { CenterDetail, CenterIcon } from './CenterDetail'
import { useCenter } from './use-center'
import './center.css'

type Mode = 'discover' | 'installed' | 'updates'
type Center = ReturnType<typeof useCenter>
type Props = {
  report: PluginHostReport | null
  pages: PageSpec[]
  refreshKey: number
  changing: boolean
  onChanged: () => void
  children: ReactNode
}

function Review({ center }: { center: Center }) {
  const { t } = useI18n()
  const [accept, setAccept] = useState(false)
  const [older, setOlder] = useState(false)
  if (!center.review || !center.catalog) return null
  const { entry, preview } = center.review
  const downgrade = preview.kind === 'downgrade'
  const added = preview.added_permissions.length > 0
  const blocked = (added && !accept) || (downgrade && !older) || !!center.busy
  const label = t(confirmation[preview.kind])
  return (
    <div className="ark-plugin-dialog">
      <ConfirmDialog title={label} detail={entry.name + ' (' + entry.id + ')'}
        confirmVariant={downgrade ? 'danger' : 'primary'} confirmDisabled={blocked}
        confirmLabel={label} cancelLabel={t('common.cancel')}
        onResolve={(ok) => { if (!ok) center.cancel(); else if (!blocked) center.confirm(accept) }}>
        <UpgradeDetails preview={preview} path={center.catalog.repository + '/' + entry.directory} />
        {added && <CheckField label={t('settings.plugins.upgrade.accept')} checked={accept} onChange={setAccept} />}
        {downgrade && <CheckField label={t('settings.plugins.upgrade.older')} checked={older} onChange={setOlder} />}
      </ConfirmDialog>
    </div>
  )
}

type ListingProps = {
  entries: PluginCenterEntry[]
  revision: string
  updates: boolean
  actions: (entry: PluginCenterEntry) => ReactNode
  onDetail: (id: string) => void
}

function Listings({ entries, revision, updates, actions, onDetail }: ListingProps) {
  const { t } = useI18n()
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('')
  const categories = Array.from(new Set(entries.map((entry) => entry.category))).filter(Boolean)
  const terms = query.toLowerCase().trim().split(/\s+/)
  const active = categories.includes(category) ? category : ''
  const visible = entries.filter((entry) => {
    const text = [entry.name, entry.description, entry.id, entry.author, entry.category, ...entry.tags].join(' ').toLowerCase()
    return (!active || active === entry.category) && terms.every((term) => text.includes(term))
  })
  if (!entries.length) return <EmptyState title={t(updates ? 'center.noUpdates' : 'center.empty')} />

  return (
    <>
      <div className="pc-filter">
        <label className="pc-query">
          <Icon name="search" size={15} />
          <input type="search" aria-label={t('center.search')} placeholder={t('center.search')}
            value={query} onChange={(event) => setQuery(event.target.value)} />
        </label>
        <select className="ark-field__select" value={active} aria-label={t('center.category')}
          onChange={(event) => setCategory(event.target.value)}>
          <option value="">{t('center.category')}</option>
          {categories.map((value) => <option key={value}>{value}</option>)}
        </select>
      </div>
      {!visible.length && <EmptyState title={t('center.noResults')} action={
        <Button size="sm" onClick={() => { setQuery(''); setCategory('') }}>{t('center.clear')}</Button>
      } />}
      <div className="pc-grid">
        {visible.map((entry) => (
          <article className="pc-card" key={entry.id}>
            <div className="pc-profile">
              <CenterIcon entry={entry} revision={revision} />
              <div>
                <button className="pc-name" onClick={() => onDetail(entry.id)}>{entry.name}</button>
                <div className="pc-byline">{entry.author} <code>v{entry.version}</code></div>
              </div>
              {entry.disabled ? <span className="ark-chip">{t('center.disabled')}</span> :
                entry.installed_version && <span className="ark-chip ark-chip--live">{entry.update_available
                  ? t('center.updates') : t('center.installed')}</span>}
            </div>
            <p className="pc-summary">{entry.description}</p>
            <div className="pc-tags">
              <span>{entry.category}</span>
              {entry.tags.map((tag) => <button key={tag} onClick={() => setQuery(tag)}>{tag}</button>)}
            </div>
            {!entry.compatible && <p className="ark-settings__hint ark-settings__hint--warn">
              {t('center.requires', { version: entry.min_ark_version })}</p>}
            <div className="pc-actions">
              <Button size="sm" variant="ghost" onClick={() => onDetail(entry.id)}>{t('center.details')}</Button>
              {actions(entry)}
            </div>
          </article>
        ))}
      </div>
    </>
  )
}

function packageLabel(entry: PluginCenterEntry) {
  if (!entry.installed_version) return 'settings.plugins.install.action'
  if (entry.update_available) return 'settings.plugins.action.upgrade'
  return entry.installed_version === entry.version ? 'center.reinstall' : 'center.replace'
}

export function PluginCenter({ children, pages, report, refreshKey, changing, onChanged }: Props): JSX.Element {
  const { t, locale } = useI18n()
  const [mode, setMode] = useState<Mode>('discover')
  const [selected, setSelected] = useState('')
  const center = useCenter(refreshKey, onChanged)
  const { catalog, busy, error, failure, loading } = center
  const open = useViewStore((s) => s.openApp)
  const selectedEntry = catalog?.plugins.find((item) => item.id === selected)
  const updates = catalog?.plugins.filter((item) => item.update_available) ?? []
  const listed = new Set(catalog?.plugins.map((item) => item.id))
  const unlisted = report && catalog && !catalog.stale
    ? [...report.plugins.map((item) => item.id), ...report.disabled].filter((id) => !listed.has(id))
    : []
  const locked = changing || !!busy || !!center.review
  function choose(tab: Mode) {
    if (locked) return
    setSelected('')
    setMode(tab)
  }
  function actions(entry: PluginCenterEntry) {
    const plugin = report?.plugins.find((item) => item.id === entry.id)
    const page = pages.find((item) => plugin?.pages.includes(item.id))
    const canOpen = page && !entry.disabled
    const offer = !entry.installed_version || entry.update_available
    return (
      <>
        {(selectedEntry || !offer) && (
          <Button size="sm" disabled={locked} onClick={() => center.download(entry)}>
            <Icon name="archive" size={13} />{t('center.download')}
          </Button>
        )}
        {canOpen && <Button size="sm" disabled={locked} onClick={() => open(page.id)}>{t('center.open')}</Button>}
        {(offer || selectedEntry) && (
          <Button size="sm" variant={offer ? 'primary' : 'default'}
            disabled={locked || loading || !entry.compatible} onClick={() => center.inspect(entry)}>
            {t(packageLabel(entry))}
          </Button>
        )}
      </>
    )
  }

  return (
    <div className="pc-root">
      <div className="pc-nav">
        <Tabs<Mode> active={mode} label={t('settings.nav.plugins.label')} onChange={choose} items={[
          { id: 'discover', label: t('center.discover') },
          { id: 'installed', label: t('center.installed') },
          { id: 'updates', label: t('center.updates'), badge: updates.length ? <i className="pc-dot" /> : null }
        ]} />
        {mode !== 'installed' && <Button size="sm" disabled={locked} onClick={() => choose('installed')}>
          <Icon name="folder" size={13} />{t('center.local')}
        </Button>}
      </div>
      {mode === 'installed' && unlisted.length > 0 && (
        <p className="ark-settings__hint">{t('center.unlisted')} <code>{unlisted.join(t('common.listSeparator'))}</code></p>
      )}
      {mode === 'installed' ? children : (
        <>
          <div className="pc-sync">
            {catalog && <>
              <span><Icon name="git" size={14} /> {catalog.repository}</span>
              <time dateTime={catalog.fetched_at}>
                {t('center.synced', { time: new Date(catalog.fetched_at).toLocaleString(locale) })}
              </time>
              {catalog.stale && <strong>{t('center.cached')}</strong>}
            </>}
            <Button size="sm" variant="ghost" disabled={locked || loading} onClick={center.refresh}>
              <Icon name="refresh" size={13} />{t(loading ? 'common.refreshing' : 'common.refresh')}
            </Button>
          </div>
          {error && <Notice tone="error" title={t('center.loadFailed')}>{error}</Notice>}
          {failure && <Notice tone="error" title={t('settings.plugins.action.failed')}>{failure}</Notice>}
          {busy && <span role="status">{t('center.busy', { name: busy })}</span>}
          {!catalog && loading && <Skeleton rows={4} />}
          {catalog && (selectedEntry ? (
            <CenterDetail key={selectedEntry.id + catalog.revision} entry={selectedEntry}
              revision={catalog.revision} repository={catalog.repository}
              onBack={() => setSelected('')} actions={actions} />
          ) : (
            <Listings key={mode} entries={mode === 'updates' ? updates : catalog.plugins} revision={catalog.revision}
              updates={mode === 'updates'} actions={actions} onDetail={setSelected} />
          ))}
        </>
      )}
      {center.review && <Review center={center} />}
    </div>
  )
}
