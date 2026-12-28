import type {
  UiAccent,
  UiBackdrop,
  UiBackdropKind,
  UiBackdropSkin,
  UiFontSize,
  UiLocale,
  UiPreferences,
  UiTheme
} from '../contracts/web-only'

export type {
  UiAccent,
  UiBackdrop,
  UiBackdropKind,
  UiBackdropSkin,
  UiFontSize,
  UiLocale,
  UiPreferences,
  UiTheme
}

export const UI_PREFERENCES_STORAGE_KEY = 'ark.ui.preferences'

/** The six gradient palettes of the VELOCITY HUD design. */
export const UI_ACCENTS: readonly UiAccent[] = ['volt', 'pulse', 'inferno', 'ultra', 'aurora', 'solar']
/** The six chat textures of the VELOCITY HUD design. */
export const UI_BACKDROP_SKINS: readonly UiBackdropSkin[] = ['streak', 'pulse', 'carbon', 'mesh', 'stars', 'plain']

/**
 * A stored backdrop image is a data URL in `localStorage`, so it must stay well
 * under the ~5 MB origin quota. The reader rejects anything larger instead of
 * letting a save throw and take the whole preference blob down with it.
 */
export const BACKDROP_IMAGE_MAX_CHARS = 1_400_000
/** Remote backgrounds are a plain https URL, not a data URL. */
export const BACKDROP_URL_MAX_CHARS = 2048

export const DEFAULT_UI_PREFERENCES: UiPreferences = {
  locale: 'zh-CN',
  fontSize: 'medium',
  theme: 'dark',
  accent: 'volt',
  voiceReadAloud: false,
  backdrop: { kind: 'skin', skin: 'streak', image: null, url: null, dim: 0.5, blur: 0, opacity: 0.55 }
}

function isLocale(value: unknown): value is UiLocale {
  return value === 'zh-CN' || value === 'en-US'
}

function isFontSize(value: unknown): value is UiFontSize {
  return value === 'small' || value === 'medium' || value === 'large'
}

function isTheme(value: unknown): value is UiTheme {
  return value === 'light' || value === 'dark' || value === 'system'
}

function isAccent(value: unknown): value is UiAccent {
  return typeof value === 'string' && (UI_ACCENTS as readonly string[]).includes(value)
}

function isBackdropSkin(value: unknown): value is UiBackdropSkin {
  return typeof value === 'string' && (UI_BACKDROP_SKINS as readonly string[]).includes(value)
}

const HEX_COLOR = /^#[0-9a-fA-F]{6}$/
const REMOTE_IMAGE_URL = /^https?:\/\//i

export function isHexColor(value: unknown): value is string {
  return typeof value === 'string' && HEX_COLOR.test(value)
}

export function isRemoteImageUrl(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= BACKDROP_URL_MAX_CHARS &&
    REMOTE_IMAGE_URL.test(value)
  )
}

function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.min(max, Math.max(min, value))
}

function normalizeBackdrop(value: unknown): UiBackdrop {
  const fallback = DEFAULT_UI_PREFERENCES.backdrop
  if (!value || typeof value !== 'object') return fallback
  const candidate = value as Partial<UiBackdrop>
  const kind: UiBackdropKind =
    candidate.kind === 'skin' || candidate.kind === 'image' || candidate.kind === 'url' ? candidate.kind : 'none'
  const skin = isBackdropSkin(candidate.skin) ? candidate.skin : fallback.skin
  const dim = clampNumber(candidate.dim, 0, 1, fallback.dim)
  const blur = clampNumber(candidate.blur, 0, 24, fallback.blur)
  const opacity = clampNumber(candidate.opacity, 0.1, 1, fallback.opacity)
  const image =
    typeof candidate.image === 'string' &&
    candidate.image.startsWith('data:image/') &&
    candidate.image.length <= BACKDROP_IMAGE_MAX_CHARS
      ? candidate.image
      : null
  const url = isRemoteImageUrl(candidate.url) ? candidate.url : null
  // A rejected source must not leave the stage on a broken layer.
  if (kind === 'image' && image === null) return { kind: 'none', skin, image: null, url: null, dim, blur, opacity }
  if (kind === 'url' && url === null) return { kind: 'none', skin, image: null, url: null, dim, blur, opacity }
  return {
    kind,
    skin,
    image: kind === 'image' ? image : null,
    url: kind === 'url' ? url : null,
    dim,
    blur,
    opacity
  }
}

export function resolveTheme(theme: UiTheme, systemPrefersDark: boolean): 'light' | 'dark' {
  if (theme === 'system') return systemPrefersDark ? 'dark' : 'light'
  return theme
}

export function normalizeUiPreferences(value: unknown): UiPreferences {
  if (!value || typeof value !== 'object') return DEFAULT_UI_PREFERENCES
  const candidate = value as Partial<UiPreferences>
  if (!isLocale(candidate.locale) || !isFontSize(candidate.fontSize)) return DEFAULT_UI_PREFERENCES
  return {
    locale: candidate.locale,
    fontSize: candidate.fontSize,
    theme: isTheme(candidate.theme) ? candidate.theme : DEFAULT_UI_PREFERENCES.theme,
    accent: isAccent(candidate.accent) ? candidate.accent : DEFAULT_UI_PREFERENCES.accent,
    voiceReadAloud: candidate.voiceReadAloud === true,
    backdrop: normalizeBackdrop(candidate.backdrop)
  }
}

export function readUiPreferences(storage: Pick<Storage, 'getItem'>): UiPreferences {
  const raw = storage.getItem(UI_PREFERENCES_STORAGE_KEY)
  if (!raw) return DEFAULT_UI_PREFERENCES
  try {
    return normalizeUiPreferences(JSON.parse(raw))
  } catch {
    return DEFAULT_UI_PREFERENCES
  }
}
