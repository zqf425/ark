import type { ProviderModelChecks } from '../../../shared/contracts/web-only'
import { useI18n } from '../../../shared/i18n'

const capabilities = [
  ['supports_vision', 'settings.providerForm.inventoryVision', 'settings.providerForm.inventoryVisionLabel'],
  ['speech', 'settings.providerForm.inventorySpeech', 'settings.providerForm.inventorySpeechLabel'],
  ['video', 'settings.providerForm.inventoryVideo', 'settings.providerForm.inventoryVideoLabel']
] as const

/** Render the model's ProviderModelChecks as a JSX group and report only the changed flag. */
export function ProviderModelCapabilities({ model, checks, disabled, onChange }: {
  model: string
  checks: ProviderModelChecks
  disabled: boolean
  onChange: (change: ProviderModelChecks) => void
}): JSX.Element {
  const { t } = useI18n()
  return (
    <div className="ark-provider-model__capabilities">
      {capabilities.map(([key, label, description]) => (
        <label key={key} className="ark-check">
          <input
            type="checkbox"
            checked={checks[key] === true}
            disabled={disabled}
            aria-label={t(description, { model: model || t('settings.providerForm.defaultModelLabel') })}
            onChange={(event) => onChange({ [key]: event.target.checked })}
          />
          {t(label)}
        </label>
      ))}
    </div>
  )
}
