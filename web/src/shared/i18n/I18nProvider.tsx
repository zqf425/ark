import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { setActiveLocale } from './current'
import { translate, type MessageKey, type MessageParams } from './messages'
import {
  DEFAULT_UI_PREFERENCES,
  readUiPreferences,
  resolveTheme,
  type UiAccent,
  type UiBackdrop,
  type UiFontSize,
  type UiLocale,
  type UiPreferences,
  type UiTheme,
  UI_PREFERENCES_STORAGE_KEY
} from './preferences'

type I18nContextValue = UiPreferences & {
  resolvedTheme: 'light' | 'dark'
  setLocale: (locale: UiLocale) => void
  setFontSize: (fontSize: UiFontSize) => void
  setTheme: (theme: UiTheme) => void
  setAccent: (accent: UiAccent) => void
  setVoiceReadAloud: (enabled: boolean) => void
  setBackdrop: (patch: Partial<UiBackdrop>) => void
  t: (key: MessageKey, params?: MessageParams) => string
}

const I18nContext = createContext<I18nContextValue | null>(null)

function initialPreferences(): UiPreferences {
  if (typeof window === 'undefined') return DEFAULT_UI_PREFERENCES
  return readUiPreferences(window.localStorage)
}

function initialSystemPrefersDark(): boolean {
  return typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: dark)').matches
}

/**
 * Persist without letting a quota failure take the rest of the preferences
 * down: a backdrop image that no longer fits is dropped from the stored blob
 * and kept in memory for the session.
 */
function persist(preferences: UiPreferences): void {
  try {
    window.localStorage.setItem(UI_PREFERENCES_STORAGE_KEY, JSON.stringify(preferences))
    return
  } catch {
    // Fall through to the image-free attempt below.
  }
  const { backdrop, ...rest } = preferences
  try {
    window.localStorage.setItem(
      UI_PREFERENCES_STORAGE_KEY,
      JSON.stringify({
        ...rest,
        backdrop: { ...backdrop, kind: backdrop.kind === 'image' ? 'none' : backdrop.kind, image: null }
      })
    )
  } catch {
    // Storage is unavailable; the session keeps working with in-memory state.
  }
}

export function I18nProvider({ children }: { children: ReactNode }): JSX.Element {
  const [preferences, setPreferences] = useState<UiPreferences>(initialPreferences)
  const [systemPrefersDark, setSystemPrefersDark] = useState(initialSystemPrefersDark)

  useEffect(() => {
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = (event: MediaQueryListEvent): void => setSystemPrefersDark(event.matches)
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [])

  useEffect(() => {
    const root = document.documentElement
    setActiveLocale(preferences.locale)
    root.lang = preferences.locale
    root.dataset.arkFontSize = preferences.fontSize
    root.dataset.arkTheme = resolveTheme(preferences.theme, systemPrefersDark)
    root.dataset.arkAccent = preferences.accent
    persist(preferences)
  }, [preferences, systemPrefersDark])

  const value = useMemo<I18nContextValue>(
    () => ({
      ...preferences,
      resolvedTheme: resolveTheme(preferences.theme, systemPrefersDark),
      setLocale: (locale) => setPreferences((current) => ({ ...current, locale })),
      setFontSize: (fontSize) => setPreferences((current) => ({ ...current, fontSize })),
      setTheme: (theme) => setPreferences((current) => ({ ...current, theme })),
      setAccent: (accent) => setPreferences((current) => ({ ...current, accent })),
      setVoiceReadAloud: (voiceReadAloud) => setPreferences((current) => ({ ...current, voiceReadAloud })),
      setBackdrop: (patch) =>
        setPreferences((current) => ({ ...current, backdrop: { ...current.backdrop, ...patch } })),
      t: (key, params) => translate(preferences.locale, key, params)
    }),
    [preferences, systemPrefersDark]
  )

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>
}

export function useI18n(): I18nContextValue {
  const context = useContext(I18nContext)
  // Developer diagnostic, not user copy: it can only fire on a wiring bug.
  if (!context) throw new Error('useI18n must be used inside I18nProvider')
  return context
}
