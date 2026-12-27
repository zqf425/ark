import { useEffect, useRef, useState, type FormEvent } from 'react'
import type { DictationSettings } from '../../../shared/contracts'
import { clearDictationSettings, desktopDictation, getDictationSettings, saveDictationSettings } from '../../../shared/desktop'
import { useI18n, type MessageKey } from '../../../shared/i18n'
import { Button, ConfirmDialog, useToast } from '../../../shared/ui'
import { CheckField, Field, TextField } from './Field'
import { KeyValue, LoadError, Notice, SettingsSection, Skeleton } from './SectionShell'

const ERRORS = new Map<string, MessageKey>([
  ['invalid_url', 'settings.dictation.invalidUrl'],
  ['invalid_model', 'settings.dictation.invalidModel'],
  ['invalid_key', 'settings.dictation.invalidKey'],
  ['key_required', 'settings.dictation.keyRequired']
])

export function DictationSection(): JSX.Element {
  const { t } = useI18n()
  const [initial, setInitial] = useState<DictationSettings | null | 'loading' | 'unsupported' | 'failed'>('loading')
  const [attempt, retry] = useState(0)
  useEffect(() => {
    let mounted = true
    const load = async (): Promise<void> => {
      try {
        const supported = await desktopDictation.supported()
        if (!mounted) return
        const value = supported ? await getDictationSettings() : 'unsupported'
        if (mounted) setInitial(value)
      } catch {
        // A shell with only local dictation might not have the settings commands.
        if (mounted) setInitial('failed')
      }
    }
    void load()
    return () => { mounted = false }
  }, [attempt])

  if (typeof initial !== 'string') return <DictationForm initial={initial} />
  return (
    <SettingsSection title={t('settings.dictation.title')}>
      {initial === 'loading' ? <Skeleton rows={3} /> : null}
      {initial === 'unsupported' ? <p className="ark-settings__hint">{t('settings.dictation.desktopOnly')}</p> : null}
      {initial === 'failed' ? (
        <LoadError message={t('settings.dictation.unavailable')} onRetry={() => {
          setInitial('loading')
          retry((n) => n + 1)
        }} />
      ) : null}
    </SettingsSection>
  )
}

function DictationForm({ initial }: { initial: DictationSettings | null }): JSX.Element {
  const { t } = useI18n()
  const toast = useToast()
  const [saved, setSaved] = useState(initial)
  const [url, setUrl] = useState(initial?.baseUrl ?? '')
  const [model, setModel] = useState(initial?.model ?? '')
  const [removeKey, setRemoveKey] = useState(false)
  const [typed, setTyped] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<MessageKey | null>(null)
  const writing = useRef(false)
  const secret = useRef<HTMLInputElement>(null)
  const changedHost = Boolean(saved?.hasApiKey && url.trim() !== saved.baseUrl)
  const needsKey = changedHost && !removeKey && !typed
  const disabled = busy || !url.trim() || !model.trim() || needsKey

  // Keep the write-only secret out of React state, browser storage and errors.
  const resetKey = (): void => {
    if (secret.current) secret.current.value = ''
    setTyped(false)
  }

  const persist = async (clear: boolean): Promise<void> => {
    if (writing.current || (!clear && disabled)) return
    const value = clear ? '' : secret.current?.value ?? ''
    if (value && !value.trim()) {
      resetKey()
      setError('settings.dictation.invalidKey')
      return
    }
    if (!clear && !removeKey && changedHost && !value.trim()) return
    writing.current = true
    setBusy(true)
    setError(null)
    resetKey()
    try {
      let next: DictationSettings | null = null
      if (clear) await clearDictationSettings()
      else {
        const keep = saved?.hasApiKey && !changedHost && !removeKey
        const key = removeKey ? '' : value || (keep ? null : '')
        next = await saveDictationSettings(url.trim(), model.trim(), key)
      }
      if (!secret.current) return
      setSaved(next)
      setUrl(next?.baseUrl ?? '')
      setModel(next?.model ?? '')
      setRemoveKey(false)
      toast.push('success', t(clear ? 'settings.dictation.restored' : 'settings.dictation.saved'))
    } catch (reason) {
      const code = reason instanceof Error ? reason.message : String(reason)
      setError(ERRORS.get(code) ?? 'settings.dictation.unavailable')
    } finally {
      writing.current = false
      setBusy(false)
    }
  }

  const onSubmit = (event: FormEvent): void => {
    event.preventDefault()
    void persist(false)
  }

  const changeUrl = (next: string): void => {
    // Neither the previous draft credential nor a removal decision moves to another URL.
    resetKey()
    setRemoveKey(false)
    setError(null)
    setUrl(next)
  }

  const keyHint = changedHost ? 'settings.dictation.keyRequired'
    : saved?.hasApiKey ? 'settings.dictation.keySaved' : 'settings.dictation.keyOptional'

  return (
    <>
      <SettingsSection
        title={t(saved ? 'settings.dictation.custom' : 'settings.dictation.system')}
        actions={saved ? (
          <Button size="sm" variant="danger" disabled={busy} onClick={() => setConfirm(true)}>
            {t('settings.dictation.reset')}
          </Button>
        ) : null}
      >
        {saved ? (
          <KeyValue rows={[
            { key: t('settings.dictation.url'), value: <code className="ark-settings__code">{saved.baseUrl}</code> },
            { key: t('settings.dictation.model'), value: <code className="ark-settings__code">{saved.model}</code> }
          ]} />
        ) : <p className="ark-settings__hint">{t('settings.dictation.systemHint')}</p>}
      </SettingsSection>
      <SettingsSection title={t('settings.dictation.formTitle')} desc={t('settings.dictation.desc')}>
        <form className="ark-settings__stack" onSubmit={onSubmit} autoComplete="off">
          <div className="ark-settings__grid">
            <TextField id="dictation-url" label={t('settings.dictation.url')} value={url} onChange={changeUrl}
              placeholder={t('settings.dictation.urlExample')} hint={t('settings.dictation.urlHint')} disabled={busy} />
            <TextField id="dictation-model" label={t('settings.dictation.model')} value={model} onChange={setModel}
              hint={t('settings.dictation.modelHint')} disabled={busy} />
          </div>
          <Field htmlFor="dictation-key" label={t('settings.dictation.key')} hint={removeKey ? undefined : t(keyHint)}>
            <input id="dictation-key" ref={secret} type="password" className="ark-field__input" spellCheck={false}
              aria-describedby="dictation-key-storage"
              autoComplete="new-password" onChange={(event) => setTyped(Boolean(event.target.value.trim()))}
              disabled={busy || removeKey || !url.trim()} />
          </Field>
          <p id="dictation-key-storage" className="ark-settings__hint">{t('settings.dictation.keyStorage')}</p>
          {saved?.hasApiKey ? (
            <CheckField label={t('settings.dictation.keyClear')} checked={removeKey} disabled={busy}
              onChange={(checked) => { resetKey(); setRemoveKey(checked) }} />
          ) : null}
          <Notice>{t('settings.dictation.notice')}</Notice>
          {error ? <Notice tone="error">{t(error)}</Notice> : null}
          <div className="ark-settings__actions">
            <Button type="submit" variant="primary" size="sm" disabled={disabled}>
              {t(busy ? 'common.saving' : 'settings.dictation.save')}
            </Button>
          </div>
        </form>
      </SettingsSection>
      {confirm ? (
        <ConfirmDialog title={t('settings.dictation.confirmTitle')} detail={t('settings.dictation.confirmDetail')}
          confirmLabel={t('common.remove')} cancelLabel={t('common.cancel')}
          onResolve={(yes) => { setConfirm(false); if (yes) void persist(true) }} />
      ) : null}
    </>
  )
}
