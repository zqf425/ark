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

export type { UiAccent, UiBackdrop, UiBackdropKind, UiBackdropSkin, UiFontSize, UiLocale, UiPreferences, UiTheme }

export const UI_PREFERENCES_STORAGE_KEY = 'ark.ui.preferences'

export const UI_ACCENTS: readonly UiAccent[] = ['volt', 'ignite', 'pulse', 'ion', 'aurora', 'glacier', 'custom']
export const UI_BACKDROP_SKINS: readonly UiBackdropSkin[] = ['grid', 'speed', 'aurora', 'dusk']

/**
 * A stored backdrop image is a data URL in `localStorage`, so it must stay well
 * under the ~5 MB origin quota. The reader rejects anything larger instead of
 * letting a save throw and take the whole preference blob down with it.
 */
export const BACKDROP_IMAGE_MAX_CHARS = 1_400_000

export const DEFAULT_UI_PREFERENCES: UiPreferences = {
  locale: 'zh-CN',
  fontSize: 'medium',
  theme: 'dark',
  accent: 'volt',
  customAccent: '#c8ff2e',
  backdrop: { kind: 'none', skin: 'grid', image: null, dim: 0.5, blur: 0 }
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

export function isHexColor(value: unknown): value is string {
  return typeof value === 'string' && HEX_COLOR.test(value)
}

function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.min(max, Math.max(min, value))
}

function normalizeBackdrop(value: unknown): UiBackdrop {
  const fallback = DEFAULT_UI_PREFERENCES.backdrop
  if (!value || typeof value !== 'object') return fallback
  const candidate = value as Partial<UiBackdrop>
  const kind: UiBackdropKind = candidate.kind === 'skin' || candidate.kind === 'image' ? candidate.kind : 'none'
  const skin = isBackdropSkin(candidate.skin) ? candidate.skin : fallback.skin
  const dim = clampNumber(candidate.dim, 0, 1, fallback.dim)
  const blur = clampNumber(candidate.blur, 0, 24, fallback.blur)
  const image =
    typeof candidate.image === 'string' &&
    candidate.image.startsWith('data:image/') &&
    candidate.image.length <= BACKDROP_IMAGE_MAX_CHARS
      ? candidate.image
      : null
  // A rejected image must not leave the stage on a broken layer.
  if (kind === 'image' && image === null) return { kind: 'none', skin, image: null, dim, blur }
  return { kind, skin, image: kind === 'image' ? image : null, dim, blur }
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
    customAccent: isHexColor(candidate.customAccent)
      ? candidate.customAccent.toLowerCase()
      : DEFAULT_UI_PREFERENCES.customAccent,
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

/* ---------- custom accent derivation ---------- */

type Rgb = { r: number; g: number; b: number }
type Hsl = { h: number; s: number; l: number }

/**
 * Six CSS values the `custom` accent preset reads (see styles/accents.css):
 * the two gradient stops plus the ink that sits on them, for the dark chassis
 * and for the light theme. Deriving them here keeps the stylesheet free of
 * colour math and guarantees a picked colour stays readable in both themes.
 */
export type AccentPack = {
  base: string
  second: string
  ink: string
  onLight: string
  secondOnLight: string
  inkOnLight: string
}

function parseHex(hex: string): Rgb | null {
  if (!HEX_COLOR.test(hex)) return null
  return {
    r: Number.parseInt(hex.slice(1, 3), 16),
    g: Number.parseInt(hex.slice(3, 5), 16),
    b: Number.parseInt(hex.slice(5, 7), 16)
  }
}

function toHex({ r, g, b }: Rgb): string {
  const channel = (value: number): string =>
    Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, '0')
  return `#${channel(r)}${channel(g)}${channel(b)}`
}

function toHsl({ r, g, b }: Rgb): Hsl {
  const red = r / 255
  const green = g / 255
  const blue = b / 255
  const max = Math.max(red, green, blue)
  const min = Math.min(red, green, blue)
  const delta = max - min
  const l = (max + min) / 2
  if (delta === 0) return { h: 0, s: 0, l }
  const s = delta / (1 - Math.abs(2 * l - 1))
  const h =
    max === red
      ? ((green - blue) / delta) % 6
      : max === green
        ? (blue - red) / delta + 2
        : (red - green) / delta + 4
  return { h: (h * 60 + 360) % 360, s, l }
}

function toRgb({ h, s, l }: Hsl): Rgb {
  const chroma = (1 - Math.abs(2 * l - 1)) * s
  const sector = (((h % 360) + 360) % 360) / 60
  const x = chroma * (1 - Math.abs((sector % 2) - 1))
  const [r1, g1, b1] =
    sector < 1
      ? [chroma, x, 0]
      : sector < 2
        ? [x, chroma, 0]
        : sector < 3
          ? [0, chroma, x]
          : sector < 4
            ? [0, x, chroma]
            : sector < 5
              ? [x, 0, chroma]
              : [chroma, 0, x]
  const offset = l - chroma / 2
  return { r: (r1 + offset) * 255, g: (g1 + offset) * 255, b: (b1 + offset) * 255 }
}

/** WCAG relative luminance, used to pick the ink that sits on the accent. */
function luminance({ r, g, b }: Rgb): number {
  const channel = (value: number): number => {
    const scaled = value / 255
    return scaled <= 0.03928 ? scaled / 12.92 : ((scaled + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

export function accentPack(hex: string): AccentPack {
  const rgb = parseHex(hex) ?? { r: 200, g: 255, b: 46 }
  const hsl = toHsl(rgb)
  // The second stop is a hue-shifted sibling, not a tint: a tint reads as a
  // fade, a sibling reads as energy.
  const second = toRgb({
    h: (hsl.h + 38) % 360,
    s: Math.min(1, hsl.s * 1.05 + 0.05),
    l: Math.min(0.7, Math.max(0.46, hsl.l))
  })
  // On paper the same hue has to survive a white surface, so it is darkened
  // into a text-safe lightness band instead of being dimmed by opacity.
  const onLight = toRgb({ h: hsl.h, s: Math.max(hsl.s, 0.6), l: 0.34 })
  const secondOnLight = toRgb({ h: (hsl.h + 38) % 360, s: Math.max(hsl.s, 0.55), l: 0.3 })
  return {
    base: toHex(rgb),
    second: toHex(second),
    ink: luminance(rgb) > 0.42 ? '#0a0f14' : '#ffffff',
    onLight: toHex(onLight),
    secondOnLight: toHex(secondOnLight),
    inkOnLight: '#ffffff'
  }
}
