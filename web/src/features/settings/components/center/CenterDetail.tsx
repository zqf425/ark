import { useEffect, useMemo, useState, type ReactNode } from 'react'
import type { PluginCenterEntry } from '../../../../shared/contracts'
import { useI18n } from '../../../../shared/i18n'
import { Button, Icon, Markdown, Tabs } from '../../../../shared/ui'
import { useDialogFocus } from '../../../../shared/ui/focus'
import { centerDocument, centerEntry, centerImage } from '../../api/plugin-center-api'
import { PermissionList, pluginError } from '../PluginDialogs'
import { KeyValue, Notice, Skeleton } from '../SectionShell'

/** Only the host can turn listed paths into image bytes. No GitHub credentials enter the DOM. */
function useImages(entry: PluginCenterEntry, revision: string, gallery: boolean) {
  const [images, setImages] = useState(new Map<string, string>())
  useEffect(() => {
    const controller = new AbortController()
    const paths = new Set([entry.icon, ...gallery ? entry.screenshots : []])
    setImages(new Map())
    for (const path of paths) {
      if (!path) continue
      void centerImage(entry, revision, path, controller.signal).then((src) => {
        if (!controller.signal.aborted) setImages((previous) => new Map(previous).set(path, src))
      }).catch(() => {
        if (!controller.signal.aborted) setImages((previous) => new Map(previous).set(path, ''))
      })
    }
    return () => controller.abort()
    // Assets are immutable for a given plugin in a pinned repository revision.
  }, [entry.id, entry.sha256, revision, gallery])
  return images
}

type EntryProps = { entry: PluginCenterEntry; revision: string }

export function CenterIcon({ entry, revision }: EntryProps): JSX.Element {
  const images = useImages(entry, revision, false)
  return <IconImage icon={entry.icon && images.get(entry.icon)} />
}

function IconImage({ icon }: { icon: string | undefined }) {
  return (
    <span className="pc-icon" aria-hidden="true">
      {icon ? <img src={icon} alt="" /> : <Icon name="plugin" size={23} />}
    </span>
  )
}

function Gallery({ entry, images }: { entry: PluginCenterEntry; images: Map<string, string> }) {
  const { t } = useI18n()
  const [zoom, setZoom] = useState('')
  const dialog = useDialogFocus(Boolean(zoom), () => setZoom(''))
  if (!entry.screenshots.length) return null
  return (
    <div className="pc-gallery">
      {entry.screenshots.map((path, index) => {
        const src = images.get(path)
        const alt = t('center.screenshot', { name: entry.name, number: index + 1 })
        return (
          <button key={path} disabled={!src} title={t('center.zoom')} onClick={() => setZoom(src ?? '')}>
            {src ? <img src={src} alt={alt} /> : src === '' ? t('center.badAsset') : <Skeleton rows={1} />}
          </button>
        )
      })}
      {zoom && (
        <div className="pc-zoom" role="dialog" aria-modal="true" aria-label={entry.name}
          ref={dialog.ref} onKeyDown={dialog.onKeyDown} onClick={() => setZoom('')}>
          <img src={zoom} alt={entry.name} />
          <Button data-autofocus>{t('common.close')}</Button>
        </div>
      )}
    </div>
  )
}

type Section = 'readme' | 'changelog' | 'permissions'
type DetailProps = EntryProps & {
  repository: string
  onBack: () => void
  actions: (item: PluginCenterEntry) => ReactNode
}

function Content({ entry, revision, repository, actions }: DetailProps) {
  const { t } = useI18n()
  const [section, setSection] = useState<Section>('readme')
  const [document, setDocument] = useState<string>()
  const [error, setError] = useState('')
  const images = useImages(entry, revision, true)
  const assets = useMemo(() => ({
    base: `https://github.com/${repository}/blob/${revision}/${entry.directory}/`, images,
    gallery: section === 'readme' ? new Set(entry.screenshots) : undefined
  }), [entry, repository, revision, images, section])

  useEffect(() => {
    if (section === 'permissions') return
    const controller = new AbortController()
    void centerDocument(entry.id, revision, section, controller.signal).then((text) => {
      if (!controller.signal.aborted) setDocument(text)
    }).catch((reason) => {
      if (!controller.signal.aborted) setError(pluginError(reason, t))
    })
    return () => controller.abort()
  }, [section, entry.id, revision, t])

  return (
    <>
      <div className="pc-profile">
        <IconImage icon={entry.icon && images.get(entry.icon)} />
        <div><h2>{entry.name}</h2><span>{t('center.author', { author: entry.author })}</span></div>
        <div className="pc-actions">{actions(entry)}</div>
      </div>
      <p className="pc-summary">{entry.description}</p>
      <div className="pc-meta">
        <code>{entry.id}</code><span>v{entry.version}</span>
        <span>{t('center.requires', { version: entry.min_ark_version })}</span>
      </div>
      <Tabs<Section> active={section} label={entry.name}
        items={[
          { id: 'readme', label: t('center.about') },
          ...(entry.has_changelog ? [{ id: 'changelog' as const, label: t('center.changes') }] : []),
          { id: 'permissions', label: t('center.permissions') }
        ]}
        onChange={(next) => {
          if (next === section) return
          setSection(next)
          setDocument(undefined)
          setError('')
        }} />
      {section === 'permissions' ? (
        <KeyValue rows={[
          { key: t('center.permissions'), value: <PermissionList values={entry.permissions} /> },
          { key: t('center.source'), value: repository + '/' + entry.directory },
          { key: t('center.revision'), value: <code>{revision}</code> },
          { key: t('center.hash'), value: <code>{entry.sha256}</code> }
        ]} />
      ) : (
        <div className="pc-document">
          {section === 'readme' && <Gallery entry={entry} images={images} />}
          {error ? <Notice tone="error">{error}</Notice> : document === undefined ? <Skeleton /> :
            <Markdown key={section} text={document || t('center.emptyDoc')} documentAssets={assets} />}
        </div>
      )}
    </>
  )
}

export function CenterDetail(props: DetailProps): JSX.Element {
  const { t } = useI18n()
  const { entry, revision, onBack } = props
  const [detail, setDetail] = useState<PluginCenterEntry>()
  const [failure, setFailure] = useState('')
  useEffect(() => {
    const controller = new AbortController()
    void centerEntry(entry.id, revision, controller.signal).then((item) => {
      if (item.id !== entry.id || item.sha256 !== entry.sha256) throw new Error(t('center.mismatch'))
      if (!controller.signal.aborted) setDetail(item)
    }).catch((reason) => {
      if (!controller.signal.aborted) setFailure(pluginError(reason, t))
    })
    return () => controller.abort()
  }, [entry, revision, t])
  return (
    <article className="pc-detail">
      <div><Button size="sm" variant="ghost" onClick={onBack}><Icon name="undo" size={14} />{t('center.back')}</Button></div>
      {failure ? <Notice tone="error" title={t('center.readFail')}>{failure}</Notice>
        : detail ? <Content {...props} entry={detail} /> : <Skeleton rows={4} />}
    </article>
  )
}
