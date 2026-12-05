import { describe, expect, it } from 'vitest'
import {
  accentPack,
  BACKDROP_IMAGE_MAX_CHARS,
  DEFAULT_UI_PREFERENCES,
  normalizeUiPreferences,
  resolveTheme
} from './preferences'

describe('UI preferences', () => {
  it('defaults to Chinese, a medium font and the dark chassis, and rejects unsupported persisted values', () => {
    expect(DEFAULT_UI_PREFERENCES).toEqual({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      accent: 'volt',
      customAccent: '#c8ff2e',
      backdrop: { kind: 'none', skin: 'grid', image: null, dim: 0.5, blur: 0 }
    })
    expect(normalizeUiPreferences({ locale: 'en-US', fontSize: 'large', theme: 'dark' })).toEqual({
      ...DEFAULT_UI_PREFERENCES,
      locale: 'en-US',
      fontSize: 'large',
      theme: 'dark'
    })
    expect(normalizeUiPreferences({ locale: 'fr-FR', fontSize: 'huge' })).toEqual(DEFAULT_UI_PREFERENCES)
  })

  it('keeps a stored accent and backdrop, and clamps what is out of range', () => {
    const stored = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'light',
      accent: 'pulse',
      customAccent: '#FF00AA',
      backdrop: { kind: 'skin', skin: 'speed', image: null, dim: 4, blur: 90 }
    })
    expect(stored.accent).toBe('pulse')
    expect(stored.customAccent).toBe('#ff00aa')
    expect(stored.backdrop).toEqual({ kind: 'skin', skin: 'speed', image: null, dim: 1, blur: 24 })
  })

  it('drops a backdrop image that is not a data URL or is too large to persist', () => {
    const oversized = `data:image/jpeg;base64,${'a'.repeat(BACKDROP_IMAGE_MAX_CHARS)}`
    const rejected = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      backdrop: { kind: 'image', image: oversized, dim: 0.4, blur: 6 }
    })
    expect(rejected.backdrop.kind).toBe('none')
    expect(rejected.backdrop.image).toBeNull()
    // The rest of the preference blob survives a rejected image.
    expect(rejected.backdrop.dim).toBe(0.4)

    const kept = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      backdrop: { kind: 'image', image: 'data:image/png;base64,AAA', dim: 0.4, blur: 6 }
    })
    expect(kept.backdrop.kind).toBe('image')
    expect(kept.backdrop.image).toBe('data:image/png;base64,AAA')
  })

  it('resolves the system preference from the active OS color scheme', () => {
    expect(resolveTheme('light', true)).toBe('light')
    expect(resolveTheme('dark', false)).toBe('dark')
    expect(resolveTheme('system', true)).toBe('dark')
    expect(resolveTheme('system', false)).toBe('light')
  })
})

describe('custom accent derivation', () => {
  it('derives a distinct second stop and an ink that stays readable', () => {
    const pack = accentPack('#c8ff2e')
    expect(pack.base).toBe('#c8ff2e')
    expect(pack.second).not.toBe(pack.base)
    // A bright accent gets dark ink; a dark one gets white ink.
    expect(pack.ink).toBe('#0a0f14')
    expect(accentPack('#1b2a4a').ink).toBe('#ffffff')
    // The light theme gets a darkened variant of the same hue, never the neon one.
    expect(pack.onLight).not.toBe(pack.base)
    expect(pack.inkOnLight).toBe('#ffffff')
  })

  it('falls back to the default preset for a malformed colour', () => {
    expect(accentPack('nope').base).toBe('#c8ff2e')
  })
})
