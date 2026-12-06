import { useId } from 'react'

/**
 * The ark mark: one glyph, two renderings.
 *
 * `tile` is the brand mark for the top bar and page kickers: the design's
 * hexagonal A-frame with the accent gradient stroke and its tip dot. `glyph`
 * is the bare linear A-frame for small inline slots (assistant avatar, command
 * palette), where the hexagon would outweigh the row it sits in. Both draw the
 * same A-frame, so the brand reads identically at 14px and 30px.
 *
 * The glyph is decorative: every call site already labels its own control, so
 * the svg is `aria-hidden` and carries no user-visible text.
 */
export type BrandMarkVariant = 'tile' | 'glyph'

export interface BrandMarkProps {
  size?: number
  variant?: BrandMarkVariant
  className?: string
}

export function BrandMark({ size = 22, variant = 'tile', className }: BrandMarkProps): JSX.Element {
  const tile = variant === 'tile'
  const gradientId = `ark-brand-${useId().replace(/:/g, '')}`
  const stroke = tile ? `url(#${gradientId})` : 'currentColor'
  return (
    <svg
      className={className ? `ark-brandmark ${className}` : 'ark-brandmark'}
      width={size}
      height={size}
      viewBox={tile ? '0 0 36 36' : '0 0 24 24'}
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      {tile ? (
        <>
          <defs>
            <linearGradient id={gradientId} x1="3.6" y1="2.6" x2="32.4" y2="33.4" gradientUnits="userSpaceOnUse">
              <stop stopColor="var(--a1)" />
              <stop offset="1" stopColor="var(--a2)" />
            </linearGradient>
          </defs>
          <path d="M18 2.6 32.4 10.3v15.4L18 33.4 3.6 25.7V10.3Z" stroke={stroke} strokeWidth="1.6" opacity=".9" />
          <path
            d="M11.6 25 18 9.6 24.4 25"
            stroke={stroke}
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path d="M14.6 19.6h6.8" stroke={stroke} strokeWidth="2.2" strokeLinecap="round" />
          <circle cx="18" cy="9.6" r="1.7" fill="var(--a1)" />
        </>
      ) : (
        <>
          <path
            d="M5.5 19 L12 5 L18.5 19"
            stroke={stroke}
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path d="M8.6 14.5 H15.4" stroke={stroke} strokeWidth="1.8" strokeLinecap="round" />
        </>
      )}
    </svg>
  )
}
