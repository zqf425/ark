import type { ReactNode } from 'react'

export type NoticeProps = {
  tone?: 'warn' | 'error'
  title?: string
  items?: string[]
  children?: ReactNode
}

/** Inline, non-transient message. Failures must stay on screen, not only toast. */
export function Notice({ tone = 'warn', title, items, children }: NoticeProps): JSX.Element {
  return (
    <div className={`ark-settings__notice${tone === 'error' ? ' ark-settings__notice--error' : ''}`} role="alert">
      {title ? <span className="ark-settings__notice-title">{title}</span> : null}
      {children}
      {items && items.length > 0 ? (
        <ul className="ark-settings__notice-list">
          {items.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}
