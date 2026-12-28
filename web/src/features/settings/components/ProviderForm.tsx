/**
 * Provider create/edit form.
 *
 * Pure form state: it never calls the api itself. The parent owns `busy` and
 * folds the returned `ProviderEntry` into a request. Editing a saved provider
 * seeds this form with the full entry (including the stored api key) from the
 * explicit edit read; the list view itself stays redacted. The label field is
 * gone from the UI but an existing label is kept in the draft so saving does
 * not silently drop it.
 *
 * Saving never promotes the entry to the default provider (aligned with
 * the provider list): a default switch silently re-routes every session that follows
 * the default, so it stays a deliberate action on the list row or in
 * Settings -> 通用, never a side effect of adding a provider.
 */
import { useRef, useState } from 'react'
import { Button } from '../../../shared/ui'
import { useI18n } from '../../../shared/i18n'
import {
  ENDPOINT_FORMATS,
  type ProviderEntry,
  type ProviderModelCatalogRequest,
  type ProviderModelCatalogResponse,
  type ProviderModelSummary,
  type SpeechProtocol
} from '../../../shared/contracts'
import { CheckField, Field, SelectField, TextField } from '../../../shared/ui/Field'
import { FORMAT_NAMES, requestUrl } from './ProviderDetail'
import {
  appendManualModel,
  buildCatalogRequest,
  mergeImportedModels,
  updateInventoryItem
} from './ProviderCatalog'
import { ProviderModelImportDialog } from './ProviderModelImportDialog'
import { Notice } from './SectionShell'
import { buildEntry, removeFirstModel, type ProviderDraft } from './ProviderDraft'
import { ProviderModelCapabilities } from './ProviderModelCapabilities'
import type { ProviderModelChecks } from '../../../shared/contracts/web-only'

/** Normalize a context-window input to a positive integer or "unknown". */
function parseContextInput(raw: string): number | undefined {
  const trimmed = raw.trim()
  if (!trimmed) return undefined
  const parsed = Number(trimmed)
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : undefined
}

type ModelRowProps = {
  id: string
  contextValue: string
  checks: ProviderModelChecks
  isDefault?: boolean
  busy: boolean
  first?: boolean
  onIdChange: (value: string) => void
  onContextChange: (raw: string) => void
  onChecksChange: (change: ProviderModelChecks) => void
  onRemove?: () => void
}

function ModelRow({
  id, contextValue, checks, isDefault, first, busy,
  onIdChange, onContextChange, onChecksChange, onRemove
}: ModelRowProps): JSX.Element {
  const { t } = useI18n()
  return (
    <div className="ark-importdialog__row">
      <input
        id={first ? 'provider-model' : undefined}
        className="ark-field__input ark-provider-model__id"
        value={id}
        disabled={busy}
        spellCheck={false}
        autoComplete="off"
        placeholder={t('settings.providerForm.modelPlaceholder')}
        aria-label={t('settings.providerForm.defaultModelLabel')}
        onChange={(event) => onIdChange(event.target.value)}
      />
      {isDefault ? (
        <span className="ark-chip ark-chip--muted">{t('settings.providerForm.defaultModelBadge')}</span>
      ) : null}
      <input
        className="ark-field__input ark-provider-model__context"
        type="number"
        min={1}
        placeholder={t('settings.providerForm.inventoryContextPlaceholder')}
        aria-label={t('settings.providerForm.inventoryContextLabel', { model: id })}
        value={contextValue}
        disabled={busy}
        onChange={(event) => onContextChange(event.target.value)}
      />
      <ProviderModelCapabilities model={id} checks={checks} disabled={busy} onChange={onChecksChange} />
      {onRemove ? (
        <button
          type="button"
          className="ark-importdialog__chip-remove"
          aria-label={t('settings.providerForm.inventoryRemove', { model: id })}
          disabled={busy}
          onClick={onRemove}
        >
          ×
        </button>
      ) : null}
    </div>
  )
}

function ManualModelInput({ busy, onAdd }: {
  busy: boolean
  onAdd: (id: string) => boolean
}): JSX.Element {
  const { t } = useI18n()
  const [model, setModel] = useState('')
  const [duplicate, setDuplicate] = useState(false)
  const commit = (): void => {
    const id = model.trim()
    if (!id) return
    const added = onAdd(id)
    setDuplicate(!added)
    if (added) setModel('')
  }
  return (
    <>
      <div className="ark-provider-form__manual">
        <input
          id="provider-model-manual"
          className="ark-field__input ark-provider-form__manual-model"
          value={model}
          disabled={busy}
          spellCheck={false}
          autoComplete="off"
          placeholder={t('settings.providerForm.addModelPlaceholder')}
          aria-label={t('settings.providerForm.addModel')}
          onChange={(event) => { setModel(event.target.value); setDuplicate(false) }}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault()
              commit()
            }
          }}
        />
        <button type="button" className="ark-linkbtn" disabled={busy} onClick={commit}>
          {t('settings.providerForm.addModel')}
        </button>
      </div>
      {duplicate ? (
        <span role="alert" className="ark-settings__hint ark-settings__hint--warn">
          {t('settings.providerForm.error.alreadyAdded', { model: model.trim() })}
        </span>
      ) : null}
    </>
  )
}

function SpeechProtocolField({ value, busy, onChange }: {
  value?: SpeechProtocol
  busy: boolean
  onChange: (protocol: SpeechProtocol) => void
}): JSX.Element {
  const { t } = useI18n()
  const labels: Record<SpeechProtocol, string> = {
    auto: t('settings.providerForm.speechProtocolAuto'),
    audio_transcriptions: t('settings.providerForm.speechProtocolFile'),
    chat_audio_url: t('settings.providerForm.speechProtocolUrl'),
    chat_input_audio: t('settings.providerForm.speechProtocolInput')
  }
  return (
    <>
      <SelectField
        id="provider-speech-protocol"
        label={t('settings.providerForm.speechProtocol')}
        value={value ?? 'auto'}
        options={Object.keys(labels) as SpeechProtocol[]}
        labels={labels}
        disabled={busy}
        onChange={onChange}
      />
      <p className="ark-settings__hint">
        {t(!value || value === 'auto' ? 'settings.providerForm.speechProtocolAutoHint' : 'settings.providerForm.speechProtocolOverrideHint')}
      </p>
    </>
  )
}

export type ProviderFormProps = {
  editing: boolean
  initial: ProviderDraft
  busy: boolean
  /** True only while the model-catalog query runs; never locks the form. */
  catalogBusy: boolean
  onCancel: () => void
  onSubmit: (entry: ProviderEntry) => Promise<void>
  onTest: (entry: ProviderEntry) => Promise<void>
  onDiscover: (request: ProviderModelCatalogRequest) => Promise<ProviderModelCatalogResponse>
}

function useCatalogImport(draft: ProviderDraft, editing: boolean, onDiscover: ProviderFormProps['onDiscover']) {
  const { t } = useI18n()
  const [catalog, setCatalog] = useState<{ token: object; models: ProviderModelSummary[] } | null>(null)
  const [catalogError, setCatalogError] = useState<string | null>(null)
  const current = useRef<object | null>(null)
  const dismiss = (): void => {
    current.current = null
    setCatalog(null)
  }
  const invalidate = (): void => {
    if (current.current) setCatalogError(t('settings.providers.catalogConnectionChanged'))
    dismiss()
  }
  const openImport = async (): Promise<void> => {
    dismiss()
    const built = buildCatalogRequest(draft, editing)
    if (!built.ok) {
      setCatalogError(built.error)
      return
    }
    setCatalogError(null)
    // A fresh token also invalidates a response for A after switching A → B → A.
    const token = {}
    current.current = token
    try {
      const { models } = await onDiscover(built.request)
      if (current.current !== token) return
      if (models.length === 0) {
        dismiss()
        setCatalogError(t('settings.providers.catalogEmpty'))
        return
      }
      setCatalog({ token, models })
    } catch (thrown) {
      if (current.current !== token) return
      dismiss()
      setCatalogError(thrown instanceof Error ? thrown.message : t('settings.providers.catalogQueryFailedShort'))
    }
  }
  const accept = (): boolean => {
    if (!catalog || catalog.token !== current.current) return false
    dismiss()
    return true
  }
  return { catalog, catalogError, dismiss, invalidate, openImport, accept }
}

export function ProviderForm({ editing, initial, busy, catalogBusy, onCancel, onSubmit, onTest, onDiscover }: ProviderFormProps): JSX.Element {
  const { t } = useI18n()
  const [draft, setDraft] = useState<ProviderDraft>(initial)
  const [advanced, setAdvanced] = useState(!!initial.speechOnlyText)
  const [error, setError] = useState<string | null>(null)
  const { catalog, catalogError, dismiss, invalidate, openImport, accept } = useCatalogImport(draft, editing, onDiscover)
  const primaryChat = !!draft.model.trim()
  const otherChatIndex = primaryChat ? -1 : draft.models.findIndex((item) => item.id.trim())
  const hasSpeech = !!draft.speechOnlyText.trim() || draft.speech || draft.models.some((item) => item.speech)
  const speechOnly = !!draft.speechOnlyText.trim() && !primaryChat && otherChatIndex === -1
  const patch = <K extends keyof ProviderDraft>(key: K, value: ProviderDraft[K]): void => {
    if (['id', 'base_url', 'api_key', 'endpoint_format', 'headers_text'].includes(key)) invalidate()
    setDraft((current) => ({ ...current, [key]: value }))
  }

  const addModel = (id: string): boolean => {
    const next = appendManualModel(draft, id)
    if (next === draft) return false
    setDraft(next)
    return true
  }

  const resolve = (): ProviderEntry | null => {
    const built = buildEntry(draft, editing)
    if (!built.ok) {
      setError(built.error)
      return null
    }
    setError(null)
    return built.entry
  }

  return (
    <div className="ark-card ark-provider-form">
      <div className="ark-provider-form__crumb">
        <Button variant="ghost" size="sm" disabled={busy} onClick={onCancel}>← {t('settings.providerForm.back')}</Button>
        <strong>{editing ? t('settings.providerForm.editTitle', { id: initial.id }) : t('settings.providerForm.createTitle')}</strong>
      </div>

      <h3 className="ark-provider-form__step"><em>1</em>{t('settings.providerForm.step.basic')}</h3>
      <div className="ark-settings__grid">
        <TextField
          id="provider-id"
          label={t('settings.providerForm.idLabel')}
          value={draft.id}
          mono
          disabled={editing || busy}
          placeholder={t('settings.providerForm.idPlaceholder')}
          hint={editing ? t('settings.providerForm.idHintEditing') : t('settings.providerForm.idHintCreating')}
          onChange={(value) => patch('id', value)}
        />
        <CheckField
          label={t('settings.providerForm.enabledLabel')}
          checked={draft.enabled}
          disabled={busy}
          onChange={(value) => patch('enabled', value)}
        />
      </div>

      <h3 className="ark-provider-form__step"><em>2</em>{t('settings.providerForm.step.connection')}</h3>
      {!speechOnly ? (
        <div className="ark-provider-seg" role="radiogroup" aria-label={t('settings.providerForm.chatFormat')}>
          {ENDPOINT_FORMATS.map((format) => (
            <button
              key={format}
              type="button"
              role="radio"
              aria-checked={draft.endpoint_format === format}
              className={draft.endpoint_format === format ? 'is-on' : ''}
              disabled={busy}
              onClick={() => patch('endpoint_format', format)}
            >
              {FORMAT_NAMES[format]}
            </button>
          ))}
        </div>
      ) : null}
      <div className="ark-settings__grid">
        <TextField
          id="provider-api-key"
          label="api_key"
          revealable
          value={draft.api_key}
          disabled={busy}
          placeholder={
            editing ? t('settings.providerForm.apiKeyPlaceholderKeep') : t('settings.providerForm.apiKeyPlaceholderNew')
          }
          hint={editing ? t('settings.providerForm.apiKeyHintEditing') : t('settings.providerForm.apiKeyHintCreating')}
          onChange={(value) => patch('api_key', value)}
        />
        <TextField
          id="provider-base-url"
          label="base_url"
          value={draft.base_url}
          mono
          disabled={busy}
          placeholder="https://api.deepseek.com"
          hint={draft.base_url.trim() && !speechOnly
            ? t('settings.providerForm.requestPreview', { url: requestUrl(draft.base_url, draft.endpoint_format) })
            : undefined}
          onChange={(value) => patch('base_url', value)}
        />
      </div>

      {hasSpeech ? (
        <p className="ark-settings__hint">
          {t('settings.providerForm.speechCredentials')} {t('settings.providerForm.speechAddress')}
        </p>
      ) : null}

      <h3 className="ark-provider-form__step"><em>3</em>{t('settings.providerForm.step.models')}</h3>
      <div className="ark-settings__grid">
        <Field
          label={t('settings.providerForm.modelsLabel')}
          htmlFor="provider-model"
          hint={t('settings.providerForm.modelsHint')}
          className="ark-provider-form__models"
        >
          <div id="provider-models" className="ark-importdialog__rows">
            <ModelRow
              id={draft.model}
              contextValue={draft.context_window_tokens}
              checks={draft}
              first
              isDefault={primaryChat}
              busy={busy}
              onChecksChange={(change) => setDraft((current) => ({ ...current, ...change }))}
              onIdChange={(value) => patch('model', value)}
              onRemove={draft.model || draft.models.length ? () => setDraft(removeFirstModel) : undefined}
              onContextChange={(raw) => patch('context_window_tokens', raw)}
            />
            {draft.models.map((item, index) => {
              const update = (change: Partial<typeof item>): void => {
                setDraft((current) => updateInventoryItem(current, index, change))
              }
              return (
                <ModelRow
                  key={index}
                  id={item.id}
                  checks={item}
                  isDefault={index === otherChatIndex}
                  contextValue={item.context_window_tokens?.toString() ?? ''}
                  busy={busy}
                  onChecksChange={update}
                  onIdChange={(id) => update({ id })}
                  onContextChange={(raw) => {
                    const parsed = parseContextInput(raw)
                    if (raw.trim() !== '' && parsed === undefined) return
                    update({ context_window_tokens: parsed })
                  }}
                  onRemove={() => patch('models', draft.models.filter((_, i) => i !== index))}
                />
              )
            })}
          </div>
          <ManualModelInput busy={busy} onAdd={addModel} />
          {hasSpeech ? <p className="ark-settings__hint">{t('settings.providers.speechHint')}</p> : null}
        </Field>
        {hasSpeech ? (
          <SpeechProtocolField
            value={draft.speech_protocol}
            busy={busy}
            onChange={(value) => patch('speech_protocol', value)}
          />
        ) : null}
      </div>

      <div className="ark-card__foot">
        <button type="button" className="ark-linkbtn" onClick={() => setAdvanced((value) => !value)}>
          {advanced ? t('settings.providerForm.advancedHide') : t('settings.providerForm.advancedShow')}
        </button>
        <Button size="sm" disabled={busy || catalogBusy} onClick={() => void openImport()}>
          {catalogBusy ? t('settings.providerForm.querying') : t('settings.providerForm.importModels')}
        </Button>
      </div>

      {advanced ? (
        <div className="ark-settings__grid">
          <Field
            label={t('settings.providerForm.speechOnlyLabel')}
            htmlFor="provider-speech-only"
            hint={t('settings.providerForm.speechOnlyHint')}
            className="ark-provider-form__models"
          >
            <textarea
              id="provider-speech-only"
              className="ark-field__area"
              value={draft.speechOnlyText}
              rows={2}
              spellCheck={false}
              disabled={busy}
              onChange={(event) => patch('speechOnlyText', event.target.value)}
            />
          </Field>
          <Field
            label={t('settings.providerForm.headersLabel')}
            htmlFor="provider-headers"
            hint={t('settings.providerForm.headersHint')}
          >
            <textarea
              id="provider-headers"
              className="ark-field__area"
              value={draft.headers_text}
              disabled={busy}
              spellCheck={false}
              placeholder={'{\n  "X-Request-Source": "ark"\n}'}
              onChange={(event) => patch('headers_text', event.target.value)}
            />
          </Field>
          <TextField
            id="provider-max-tokens"
            label={t('settings.providerForm.maxTokensLabel')}
            value={draft.max_tokens}
            disabled={busy}
            placeholder="4096"
            type="number"
            hint={t('settings.providerForm.maxTokensHint')}
            onChange={(value) => patch('max_tokens', value)}
          />
          <TextField
            id="provider-temperature"
            label={t('settings.providerForm.temperatureLabel')}
            value={draft.temperature}
            disabled={busy}
            placeholder="0.3"
            type="number"
            hint={t('settings.providerForm.maxTokensHint')}
            onChange={(value) => patch('temperature', value)}
          />
        </div>
      ) : null}

      {catalog ? (
        <ProviderModelImportDialog
          catalog={catalog.models}
          draft={draft}
          onCancel={dismiss}
          onConfirm={(rows) => {
            if (accept()) setDraft((current) => mergeImportedModels(current, rows))
          }}
        />
      ) : null}

      {error ? <Notice tone="error" title={t('settings.providerForm.validationFailed')}>{error}</Notice> : null}
      {catalogError ? <Notice tone="error" title={t('settings.providerForm.catalogFailed')}>{catalogError}</Notice> : null}

      <div className="ark-provider-form__footer">
        {!speechOnly ? (
          <Button
            size="sm"
            disabled={busy}
            onClick={() => {
              const entry = resolve()
              if (entry?.model) void onTest(entry)
            }}
          >
            {hasSpeech ? t('settings.providers.testChat') : t('settings.providers.testConnection')}
          </Button>
        ) : null}
        <Button variant="ghost" size="sm" disabled={busy} onClick={onCancel}>
          {t('common.cancel')}
        </Button>
        <Button
          variant="primary"
          size="sm"
          disabled={busy}
          onClick={() => {
            const entry = resolve()
            if (entry) void onSubmit(entry)
          }}
        >
          {busy ? t('common.saving') : t('common.save')}
        </Button>
      </div>
    </div>
  )
}
