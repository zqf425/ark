/**
 * The chat stage's backdrop: a user image, an accent-derived texture, or nothing.
 *
 * Purely decorative, so it renders no accessible text and never takes pointer
 * events. The image, dim, blur and opacity arrive as inline custom properties
 * because they are per-user values, not theme tokens; every colour comes from
 * the stylesheet (see styles/velocity-skin.css).
 */
import type { CSSProperties } from 'react'
import { useI18n } from '../../../shared/i18n'

export function ChatBackdrop(): JSX.Element | null {
  const { backdrop } = useI18n()
  // A remote URL is stored separately from the uploaded data URL so the
  // preference stays small; both paint through the same media layer.
  const source =
    backdrop.kind === 'image' ? backdrop.image : backdrop.kind === 'url' ? backdrop.url : null
  const skin = backdrop.kind === 'skin' ? backdrop.skin : null
  if (!source && !skin) return null
  return (
    <div
      className={[
        'ark-backdrop',
        skin ? `ark-backdrop--${skin}` : '',
        source ? 'ark-backdrop--source' : '',
        source ? 'has-image' : ''
      ]
        .filter(Boolean)
        .join(' ')}
      aria-hidden="true"
    >
      <div
        className="ark-backdrop__media"
        style={
          {
            '--ark-backdrop-image': source ? `url("${source.replace(/"/g, '%22')}")` : 'none',
            '--ark-backdrop-blur': `${backdrop.blur}px`,
            '--ark-backdrop-opacity': String(backdrop.opacity)
          } as CSSProperties
        }
      />
      <div className="ark-backdrop__fx" />
      <div
        className="ark-backdrop__scrim"
        style={{ '--ark-backdrop-dim': `${Math.round(backdrop.dim * 100)}%` } as CSSProperties}
      />
      <div className="ark-backdrop__vignette" />
    </div>
  )
}
