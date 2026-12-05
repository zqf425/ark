/**
 * The ark mark: one glyph, two renderings.
 *
 * `tile` is the brand plate (accent square + reversed glyph) for the top bar
 * and page kickers; `glyph` is the bare linear mark for small inline slots
 * (assistant avatar, empty states), where a plate would outweigh the row it
 * sits in. Both draw the same A-frame, so the brand reads identically at 14px
 * and 22px — the previous top bar squeezed the three letters "Ark" into a 22px
 * tile, which is why the wordmark had to move out beside it.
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
  const ink = tile ? 'var(--ark-primary-text)' : 'currentColor'
  return (
    <svg
      className={className ? `ark-brandmark ${className}` : 'ark-brandmark'}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      {tile ? <rect x="0" y="0" width="24" height="24" rx="6" fill="var(--ark-primary)" /> : null}
      <path
        d="M5.5 19 L12 5 L18.5 19"
        stroke={ink}
        strokeWidth={tile ? 2.4 : 1.8}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path d="M8.6 14.5 H15.4" stroke={ink} strokeWidth={tile ? 2.4 : 1.8} strokeLinecap="round" />
    </svg>
  )
}
