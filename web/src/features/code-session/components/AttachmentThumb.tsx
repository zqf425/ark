/**
 * Attachment thumbnail with the shared lightbox.
 *
 * This is the single image-preview surface for both the message canvas
 * (`ThreadItem.attachments` outcomes) and the composer (`PickedAttachment`):
 * an image renders as a small rounded thumbnail that opens the full-screen
 * lightbox on click; any non-image (or a broken image load) keeps the plain
 * filename chip so the row never blocks on the runtime.
 */
import { useEffect, useState } from 'react'
import type { AttachmentPreview } from './attachment-preview-model'
import { isImagePreview } from './attachment-preview-model'
import { AttachmentLightbox, type LightboxAttachment } from './AttachmentLightbox'
import { fetchAttachmentObjectUrl, releaseAttachmentObjectUrl } from '../api/attachments-api'

export function AttachmentThumb({ preview, tone }: {
  preview: AttachmentPreview
  /** `warn` keeps the degraded-delivery styling of outcome chips. */
  tone?: 'quiet' | 'warn'
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const [thumbUrl, setThumbUrl] = useState<string | null>(null)
  const isImage = isImagePreview(preview)

  // Thumbnails load lazily per mounted row. The request lives in an effect, not
  // in render: this row re-renders on every streamed token, and a fetch started
  // from render sent another authenticated GET (and orphaned another blob URL)
  // each time. The api layer serves concurrent holders from one request, and the
  // release keeps the cache from growing with every preview scrolled past. A
  // failed load leaves `thumbUrl` null, which renders the filename chip instead
  // of a broken image, and the effect only retries when the preview changes.
  useEffect(() => {
    if (!isImage) return
    let alive = true
    setThumbUrl(null)
    fetchAttachmentObjectUrl(preview.id)
      .then((url) => {
        if (alive) setThumbUrl(url)
      })
      .catch(() => {
        if (alive) setThumbUrl(null)
      })
    return () => {
      alive = false
      releaseAttachmentObjectUrl(preview.id)
    }
  }, [isImage, preview.id])

  const lightbox: LightboxAttachment = { id: preview.id, name: preview.name }
  const toneClass = tone === 'warn' ? ' ark-thumb--warn' : ''

  if (!isImage || !thumbUrl) {
    return (
      <span className={`ark-thumb ark-thumb--file${toneClass}`} title={preview.name}>
        <span className="ark-thumb__name">{preview.name}</span>
        {open ? <AttachmentLightbox attachment={lightbox} onClose={() => setOpen(false)} /> : null}
      </span>
    )
  }

  return (
    <>
      <button
        type="button"
        className={`ark-thumb ark-thumb--image${toneClass}`}
        title={preview.name}
        aria-haspopup="dialog"
        onClick={() => setOpen(true)}
      >
        <img className="ark-thumb__img" src={thumbUrl} alt={preview.name} draggable={false} />
      </button>
      {open ? <AttachmentLightbox attachment={lightbox} onClose={() => setOpen(false)} /> : null}
    </>
  )
}
