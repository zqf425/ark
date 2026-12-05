/**
 * The chat stage's backdrop: a user image, an accent-derived skin, or nothing.
 *
 * Purely decorative, so it renders no accessible text and never takes pointer
 * events. The image, dim and blur arrive as inline custom properties because
 * they are per-user values, not theme tokens; every colour comes from the
 * stylesheet (see styles/backdrop.css).
 */
import type { CSSProperties } from 'react'
import { useI18n } from '../../../shared/i18n'

export function ChatBackdrop(): JSX.Element | null {
  const { backdrop } = useI18n()
  const image = backdrop.kind === 'image' ? backdrop.image : null
  const skin = backdrop.kind === 'skin' ? backdrop.skin : null
  if (!image && !skin) return null
  return (
    <div className={skin ? `ark-backdrop ark-backdrop--${skin}` : 'ark-backdrop'} aria-hidden="true">
      <div
        className="ark-backdrop__media"
        style={
          {
            '--ark-backdrop-image': image ? `url(${image})` : 'none',
            '--ark-backdrop-blur': `${backdrop.blur}px`
          } as CSSProperties
        }
      />
      <div
        className="ark-backdrop__scrim"
        style={{ '--ark-backdrop-dim': `${Math.round(backdrop.dim * 100)}%` } as CSSProperties}
      />
    </div>
  )
}
