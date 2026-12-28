import { describe, expect, it } from 'vitest'
import {
  BACKDROP_IMAGE_MAX_CHARS,
  DEFAULT_UI_PREFERENCES,
  normalizeUiPreferences,
  resolveTheme
} from './preferences'

describe('UI preferences', () => {
  it('defaults to Chinese, a medium font, the dark chassis and the volt palette', () => {
    expect(DEFAULT_UI_PREFERENCES).toEqual({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      accent: 'volt',
      voiceReadAloud: false,
      backdrop: { kind: 'skin', skin: 'streak', image: null, url: null, dim: 0.5, blur: 0, opacity: 0.55 }
    })
    expect(normalizeUiPreferences({ locale: 'en-US', fontSize: 'large', theme: 'dark' })).toEqual({
      ...DEFAULT_UI_PREFERENCES,
      locale: 'en-US',
      fontSize: 'large',
      theme: 'dark'
    })
    expect(normalizeUiPreferences({ locale: 'fr-FR', fontSize: 'huge' })).toEqual(DEFAULT_UI_PREFERENCES)
  })

  it('only enables voice playback for an explicit boolean true', () => {
    const previous = { locale: 'en-US', fontSize: 'large' }
    for (const voiceReadAloud of [undefined, null, false, 'true', 1]) {
      expect(normalizeUiPreferences({ ...previous, voiceReadAloud }).voiceReadAloud).toBe(false)
    }
    expect(normalizeUiPreferences({ ...previous, voiceReadAloud: true }).voiceReadAloud).toBe(true)
  })

  it('keeps a stored accent and backdrop, and clamps what is out of range', () => {
    const stored = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'light',
      accent: 'inferno',
      backdrop: { kind: 'skin', skin: 'mesh', image: null, dim: 4, blur: 90, opacity: 4 }
    })
    expect(stored.accent).toBe('inferno')
    expect(stored.backdrop).toEqual({ kind: 'skin', skin: 'mesh', image: null, url: null, dim: 1, blur: 24, opacity: 1 })
  })

  it('rejects retired palettes and textures instead of painting a missing layer', () => {
    expect(
      normalizeUiPreferences({ locale: 'zh-CN', fontSize: 'medium', theme: 'dark', accent: 'glacier' }).accent
    ).toBe('volt')
    expect(
      normalizeUiPreferences({
        locale: 'zh-CN',
        fontSize: 'medium',
        theme: 'dark',
        backdrop: { kind: 'skin', skin: 'grid' }
      }).backdrop.skin
    ).toBe('streak')
  })

  it('accepts a remote backdrop URL and rejects anything that is not http(s)', () => {
    const kept = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      backdrop: { kind: 'url', url: 'https://example.com/bg.png', dim: 0.4, blur: 4 }
    })
    expect(kept.backdrop.kind).toBe('url')
    expect(kept.backdrop.url).toBe('https://example.com/bg.png')

    const rejected = normalizeUiPreferences({
      locale: 'zh-CN',
      fontSize: 'medium',
      theme: 'dark',
      backdrop: { kind: 'url', url: 'javascript:alert(1)' }
    })
    expect(rejected.backdrop.kind).toBe('none')
    expect(rejected.backdrop.url).toBeNull()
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
