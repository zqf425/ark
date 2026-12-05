/**
 * Appearance: language, font size, theme, the accent energy, and the chat
 * backdrop.
 *
 * Everything here is device-local renderer state (see `UiPreferences` in
 * `shared/contracts/web-only.ts`); nothing is sent to the runtime. The accent
 * swatches preview a preset without switching the app to it — `accents.css`
 * remaps `--ark-accent` / `--ark-accent-2` on the swatch element itself — so a
 * user can compare presets before committing to one.
 */
import { useRef } from 'react'
import { Button, useToast } from '../../../shared/ui'
import { readBackdropImage } from '../../../shared/ui/backdrop-image'
import {
  useI18n,
  UI_ACCENTS,
  UI_BACKDROP_SKINS,
  type MessageKey,
  type UiAccent,
  type UiBackdropSkin,
  type UiFontSize,
  type UiLocale,
  type UiTheme
} from '../../../shared/i18n'
import { ChatBackdrop } from '../../code-session/components/ChatBackdrop'
import { SelectField } from './Field'
import { SettingsSection } from './SectionShell'
import '../settings-appearance.css'

const ACCENT_LABEL_KEYS: Record<UiAccent, MessageKey> = {
  volt: 'settings.accent.volt',
  ignite: 'settings.accent.ignite',
  pulse: 'settings.accent.pulse',
  ion: 'settings.accent.ion',
  aurora: 'settings.accent.aurora',
  glacier: 'settings.accent.glacier',
  custom: 'settings.accent.custom'
}

const SKIN_LABEL_KEYS: Record<UiBackdropSkin, MessageKey> = {
  grid: 'settings.backdrop.skin.grid',
  speed: 'settings.backdrop.skin.speed',
  aurora: 'settings.backdrop.skin.aurora',
  dusk: 'settings.backdrop.skin.dusk'
}

/** Language / font size / theme plus the accent energy picker. */
export function AppearancePreferences(): JSX.Element {
  const { locale, fontSize, theme, accent, customAccent, setLocale, setFontSize, setTheme, setAccent, setCustomAccent, t } =
    useI18n()
  return (
    <SettingsSection title={t('settings.appearance.title')} desc={t('settings.appearance.desc')}>
      {/* Three independent device-local preferences share one row. */}
      <div className="ark-settings__grid ark-settings__grid--appearance">
        <SelectField<UiLocale>
          id="settings-language"
          label={t('settings.language')}
          value={locale}
          options={['zh-CN', 'en-US']}
          labels={{ 'zh-CN': t('settings.language.zh-CN'), 'en-US': t('settings.language.en-US') }}
          onChange={setLocale}
        />
        <SelectField<UiFontSize>
          id="settings-font-size"
          label={t('settings.fontSize')}
          value={fontSize}
          options={['small', 'medium', 'large']}
          labels={{ small: t('settings.fontSize.small'), medium: t('settings.fontSize.medium'), large: t('settings.fontSize.large') }}
          onChange={setFontSize}
        />
        <SelectField<UiTheme>
          id="settings-theme"
          label={t('settings.theme')}
          value={theme}
          options={['light', 'dark', 'system']}
          labels={{ light: t('settings.theme.light'), dark: t('settings.theme.dark'), system: t('settings.theme.system') }}
          onChange={setTheme}
        />
      </div>

      <div className="ark-appearance__block">
        <div className="ark-appearance__label">
          <span>{t('settings.accent')}</span>
          <p className="ark-settings__hint">{t('settings.accent.hint')}</p>
        </div>
        <div className="ark-accent-swatches" role="radiogroup" aria-label={t('settings.accent')}>
          {UI_ACCENTS.map((id) => (
            <button
              key={id}
              type="button"
              role="radio"
              aria-checked={accent === id}
              className="ark-accent-swatch"
              data-ark-accent={id}
              onClick={() => setAccent(id)}
            >
              <span className="ark-accent-swatch__chip" aria-hidden="true" />
              <span className="ark-accent-swatch__label">{t(ACCENT_LABEL_KEYS[id])}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="ark-appearance__block">
        <label className="ark-appearance__color" htmlFor="settings-accent-custom">
          <span>{t('settings.accent.customLabel')}</span>
          <input
            id="settings-accent-custom"
            type="color"
            value={customAccent}
            onChange={(event) => setCustomAccent(event.target.value)}
          />
        </label>
        <p className="ark-settings__hint">{t('settings.accent.customHint')}</p>
      </div>

      {/* Live sample so a font-size switch is visible without leaving settings. */}
      <div className="ark-settings__font-preview" aria-label={t('settings.fontSize.previewAria')}>
        <p>{t('settings.fontSize.previewMessage')}</p>
        <pre><code>{'fn main() {\n    println!("ark");\n}'}</code></pre>
      </div>
    </SettingsSection>
  )
}

/** Chat stage backdrop: nothing, an accent-derived skin, or the user's image. */
export function ChatBackdropSettings(): JSX.Element {
  const { backdrop, setBackdrop, t } = useI18n()
  const toast = useToast()
  const fileRef = useRef<HTMLInputElement>(null)

  const onFile = async (file: File | undefined): Promise<void> => {
    if (!file) return
    const result = await readBackdropImage(file)
    if (!result.ok) {
      toast.push('error', result.reason === 'too-large' ? t('settings.backdrop.tooLarge') : t('settings.backdrop.readFailed'))
      return
    }
    setBackdrop({ kind: 'image', image: result.dataUrl })
  }

  return (
    <SettingsSection title={t('settings.backdrop.title')} desc={t('settings.backdrop.desc')}>
      <div className="ark-backdrop-picker" role="radiogroup" aria-label={t('settings.backdrop.title')}>
        <button
          type="button"
          role="radio"
          aria-checked={backdrop.kind === 'none'}
          className="ark-backdrop-option"
          onClick={() => setBackdrop({ kind: 'none' })}
        >
          <span className="ark-backdrop-option__thumb is-empty" aria-hidden="true" />
          <span className="ark-backdrop-option__label">{t('settings.backdrop.none')}</span>
        </button>
        {UI_BACKDROP_SKINS.map((skin) => (
          <button
            key={skin}
            type="button"
            role="radio"
            aria-checked={backdrop.kind === 'skin' && backdrop.skin === skin}
            className="ark-backdrop-option"
            onClick={() => setBackdrop({ kind: 'skin', skin })}
          >
            <span className={`ark-backdrop-option__thumb ark-backdrop--${skin}`} aria-hidden="true">
              <span className="ark-backdrop__media" />
            </span>
            <span className="ark-backdrop-option__label">{t(SKIN_LABEL_KEYS[skin])}</span>
          </button>
        ))}
      </div>

      <div className="ark-appearance__actions">
        <input
          ref={fileRef}
          type="file"
          accept="image/*"
          hidden
          onChange={(event) => {
            const file = event.target.files?.[0]
            // Reset so picking the same file twice still fires a change.
            event.target.value = ''
            void onFile(file)
          }}
        />
        <Button size="sm" onClick={() => fileRef.current?.click()}>
          {t('settings.backdrop.upload')}
        </Button>
        {backdrop.kind === 'image' ? (
          <Button size="sm" variant="ghost" onClick={() => setBackdrop({ kind: 'none', image: null })}>
            {t('settings.backdrop.clear')}
          </Button>
        ) : null}
      </div>

      <div className="ark-appearance__sliders">
        <label className="ark-appearance__range">
          <span>{t('settings.backdrop.dim')}</span>
          <input
            type="range"
            min={0}
            max={100}
            step={5}
            value={Math.round(backdrop.dim * 100)}
            onChange={(event) => setBackdrop({ dim: Number(event.target.value) / 100 })}
          />
        </label>
        <label className="ark-appearance__range">
          <span>{t('settings.backdrop.blur')}</span>
          <input
            type="range"
            min={0}
            max={24}
            step={1}
            value={backdrop.blur}
            onChange={(event) => setBackdrop({ blur: Number(event.target.value) })}
          />
        </label>
      </div>

      {/* The real backdrop layer over sample rows, so readability is judged
          against the surface the transcript actually renders on. */}
      <div className="ark-backdrop-preview" aria-label={t('settings.backdrop.previewAria')}>
        <ChatBackdrop />
        <div className="ark-backdrop-preview__rows" aria-hidden="true">
          <span className="is-user" />
          <span className="is-reply" />
          <span className="is-reply is-short" />
        </div>
      </div>
    </SettingsSection>
  )
}
