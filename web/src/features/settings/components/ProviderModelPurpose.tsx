import { useI18n } from '../../../shared/i18n'

/** Use the same explicit choice for hand-entered and imported models. */
export function ProviderModelPurpose({ model, speech, disabled, onChange }: {
  model: string
  speech?: boolean
  disabled?: boolean
  onChange: (speech: boolean) => void
}): JSX.Element {
  const { t } = useI18n()
  return (
    <select
      className="ark-field__select ark-provider-model__purpose"
      aria-label={t('settings.providerForm.purposeLabel', { model: model || t('settings.providerForm.defaultModelLabel') })}
      value={speech ? 'speech' : 'chat'}
      disabled={disabled}
      onChange={(event) => onChange(event.target.value === 'speech')}
    >
      <option value="chat">{t('settings.providers.chat')}</option>
      <option value="speech">{t('settings.providers.speech')}</option>
    </select>
  )
}
