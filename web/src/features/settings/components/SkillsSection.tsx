/** Edit the scan policy only. The runtime owns path expansion and directory discovery. */
import { useEffect, useState } from 'react'
import { Button, useToast } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import { useMounted } from '../../../shared/api/use-mounted'
import { isDesktopShell, pickFolder } from '../../../shared/desktop'
import type { SkillsSettings } from '../../../shared/contracts'
import { SKILLS_EXTRA_DIRS_MAX } from '../../../shared/contracts/web-only'
import { useSkills, type SkillsApi } from '../hooks/use-skills'
import type { SettingsApi } from '../hooks/use-settings'
import { describeOutcome } from '../../../shared/api/outcome'
import { CheckField, Field } from '../../../shared/ui/Field'
import { LoadError, Notice, SettingsSection, Skeleton } from './SectionShell'

/** Compare displayed spellings without lowercasing case-sensitive POSIX paths. */
function pathKey(path: string): string {
  const slashes = path.trim().replaceAll('\\', '/').replace(/^\/\/\?\/UNC\//i, '//').replace(/^\/\/\?\//, '')
  const windows = /^(?:[A-Za-z]:\/|\/\/)/.test(slashes)
  const key = slashes.replace(/\/+$/, '') || '/'
  return windows ? key.toLowerCase() : key
}

function rootIndex(api: SkillsApi) {
  const aliases = new Map<string, string>()
  for (const [raw, resolved] of Object.entries(api.rootAliases)) {
    if (resolved) aliases.set(pathKey(raw), pathKey(resolved))
  }
  const key = (path: string) => aliases.get(pathKey(path)) ?? pathKey(path)
  const roots = new Map<string, string>()
  for (const path of api.roots) {
    const id = key(path)
    if (!roots.has(id)) roots.set(id, path)
  }
  return { key, roots }
}

function useDirectoryEditor(settings: SettingsApi, api: SkillsApi) {
  const { t } = useI18n()
  const toast = useToast()
  const mounted = useMounted()
  const [skills, setSkills] = useState(settings.config?.skills)
  const [path, setPath] = useState('')
  const [pending, setPending] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const { key, roots } = rootIndex(api)
  const busy = pending || settings.saving !== null || api.status === 'loading'
  const excluded = skills?.excluded_dirs ?? []

  // The settings hook refetches the configuration asynchronously after a
  // patch. Keep the accepted policy available for the next edit in between.
  useEffect(() => { setSkills(settings.config?.skills) }, [settings.config])

  const save = async (next: SkillsSettings): Promise<boolean> => {
    setPending(true)
    setProblem(null)
    try {
      const result = await settings.save({ skills: next }, 'skills')
      if (!mounted.current) return false
      if (!result.ok) {
        setProblem(describeOutcome(result))
        return false
      }
      if (result.value.result === 'rejected') {
        setProblem(result.value.reason)
        return false
      }
      setSkills(next)
      await api.refresh()
      if (mounted.current) toast.push('success', t('settings.skills.saveSucceeded'))
      return true
    } finally {
      if (mounted.current) setPending(false)
    }
  }

  const add = async (value: string) => {
    const dir = value.trim()
    if (!skills || !dir || busy) return
    const id = key(dir)
    const remaining = excluded.filter((item) => key(item) !== id)
    if (remaining.length < excluded.length) {
      if (await save({ ...skills, excluded_dirs: remaining })) setPath('')
    } else if (roots.has(id) || skills.extra_dirs.some((item) => key(item) === id)) {
      setProblem(t('settings.skills.duplicate'))
    } else if (skills.extra_dirs.length >= SKILLS_EXTRA_DIRS_MAX) {
      setProblem(t('settings.skills.extraDirsTooMany', { max: SKILLS_EXTRA_DIRS_MAX }))
    } else if (await save({ ...skills, extra_dirs: [...skills.extra_dirs, dir] })) {
      setPath('')
    }
  }

  const browse = async () => {
    setPending(true)
    try {
      const folder = await pickFolder()
      if (mounted.current && folder) await add(folder)
    } catch {
      if (mounted.current) setProblem(t('settings.skills.pickFailed'))
    } finally {
      if (mounted.current) setPending(false)
    }
  }

  const remove = (dir: string) => {
    if (!skills || busy) return
    const id = key(dir)
    const extras = skills.extra_dirs.filter((item) => key(item) !== id)
    if (extras.length !== skills.extra_dirs.length) {
      void save({ ...skills, extra_dirs: extras })
    } else if (!excluded.some((item) => key(item) === id)) {
      void save({ ...skills, excluded_dirs: [...excluded, dir] })
    }
  }

  return { skills, path, setPath, busy, problem, setProblem, roots, add, browse, remove, save }
}

export function SkillsSection({ settings }: { settings: SettingsApi }): JSX.Element {
  const { t } = useI18n()
  const api = useSkills()
  const editor = useDirectoryEditor(settings, api)
  const { skills, roots, path, busy } = editor
  const editable = !busy && api.status === 'ready'
  const loading = api.status === 'loading' || api.status === 'idle'

  return (
    <SettingsSection
      title={t('settings.skills.title')}
      desc={t('settings.skills.desc')}
      actions={
        <Button size="sm" disabled={busy} onClick={() => void api.refresh()}>
          {loading ? t('common.refreshing') : t('common.refresh')}
        </Button>
      }
    >
      {settings.status === 'error' ? (
        <LoadError message={settings.error ?? t('settings.skills.loadFailed')} onRetry={() => void settings.refresh()} />
      ) : skills ? (
        <div className="ark-settings__stack">
          <div className="ark-card__foot">
            <CheckField label={t('settings.skills.configEnabled')} checked={skills.enabled} disabled={busy}
              onChange={(enabled) => void editor.save({ ...skills, enabled })} />
            <span className="ark-settings__hint">{t('settings.skills.configEnabledHint')}</span>
          </div>
          <Field label={t('settings.skills.directory')} htmlFor="skills-directory"
            hint={t('settings.skills.directoryHint', { max: SKILLS_EXTRA_DIRS_MAX })}>
            <form className="ark-field__inline" onSubmit={(event) => {
              event.preventDefault()
              if (editable) void editor.add(path)
            }}>
              <input id="skills-directory" className="ark-field__input" type="text"
                placeholder={t('settings.skills.placeholder')} spellCheck={false} disabled={!editable}
                value={path} onChange={(event) => { editor.setPath(event.target.value); editor.setProblem(null) }} />
              {isDesktopShell() ? (
                <Button size="sm" disabled={!editable} onClick={() => void editor.browse()}>{t('settings.skills.pick')}</Button>
              ) : null}
              <Button size="sm" variant="primary" type="submit" disabled={!editable || !path.trim()}>{t('settings.skills.add')}</Button>
            </form>
          </Field>
          {editor.problem ? <Notice tone="error" title={t('settings.skills.saveFailed')}>{editor.problem}</Notice> : null}
          {skills.excluded_dirs?.length ? (
            <div className="ark-settings__row">
              <Button size="sm" disabled={!editable} onClick={() => void editor.save({ ...skills, excluded_dirs: [] })}>
                {t('settings.skills.restore')}
              </Button>
              <span className="ark-settings__hint">{t('settings.skills.excluded', { count: skills.excluded_dirs.length })}</span>
            </div>
          ) : null}
        </div>
      ) : <Skeleton rows={2} />}

      {api.status === 'error' ? (
        <LoadError message={api.error ?? t('settings.skills.loadFailed')} onRetry={() => void api.refresh()} />
      ) : roots.size ? (
        <div className="ark-settings__list">
          {[...roots].map(([id, root]) => (
            <div key={id} className="ark-card">
              <div className="ark-card__head">
                <code className="ark-settings__code ark-settings__code--fill">{root}</code>
                <Button size="sm" variant="ghost" disabled={!editable || !skills || settings.status === 'error'}
                  aria-label={t('settings.skills.removeLabel', { path: root })} onClick={() => editor.remove(root)}>
                  {t('settings.skills.remove')}
                </Button>
              </div>
            </div>
          ))}
        </div>
      ) : loading ? <Skeleton rows={2} /> : (
        <p className="ark-settings__hint">{t(skills?.enabled ? 'settings.skills.empty' : 'settings.skills.disabledHint')}</p>
      )}
    </SettingsSection>
  )
}
