import { useEffect, useRef, useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { useI18n } from '../../../shared/i18n'
import { translateNow } from '../../../shared/i18n/current'
import { uploadAttachment } from '../api/attachments-api'
import { useCodeSessionStore } from '../state/store'
import type { AttachmentPreview } from './attachment-preview-model'
import { AttachmentThumb } from './AttachmentThumb'

/** Base64 of a file is ~4/3 of its bytes; keep uploads inside the runtime cap. */
const MAX_ATTACHMENT_BYTES = 20 * 1024 * 1024

function toBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result).split(',')[1] ?? '')
    reader.onerror = () => reject(reader.error ?? new Error('read failed'))
    reader.readAsDataURL(file)
  })
}

/** Pick, paste and box-wide drop all share the same upload tickets and byte cap. */
export function useComposerAttachments(
  threadId: string | null,
  inputDisabled: boolean,
  reportError: (message: string | null) => void
) {
  const { t } = useI18n()
  const fileRef = useRef<HTMLInputElement | null>(null)
  const uploadTicket = useRef(0)
  const uploadsInFlight = useRef(0)
  const [pending, setPending] = useState<AttachmentPreview[]>([])
  const uploadedDraft = useCodeSessionStore((s) => threadId ? s.attachmentDrafts[threadId] : undefined)
  const attachments = uploadedDraft ?? pending
  const setAttachments = (update: (current: AttachmentPreview[]) => AttachmentPreview[]): void => {
    if (threadId) useCodeSessionStore.getState().updateAttachmentDraft(threadId, update)
    else setPending(update)
  }
  const [uploading, setUploading] = useState(false)
  /** Visual drop-target state while a file drag hovers over the composer. */
  const [dragOver, setDragOver] = useState(false)
  useEffect(() => () => {
    uploadTicket.current += 1
  }, [threadId])

  const pickFiles = async (files: FileList | null): Promise<void> => {
    if (!files || files.length === 0) return
    const ticket = uploadTicket.current
    uploadsInFlight.current += 1
    setUploading(true)
    reportError(null)
    try {
      for (const file of Array.from(files)) {
        if (ticket !== uploadTicket.current) return
        if (file.size > MAX_ATTACHMENT_BYTES) {
          reportError(t('canvas.composer.attachmentTooLarge', { name: file.name }))
          continue
        }
        const content = await toBase64(file)
        if (ticket !== uploadTicket.current) return
        const uploaded = await uploadAttachment({
          original_filename: file.name,
          mime_type: file.type || undefined,
          content
        })
        if (ticket !== uploadTicket.current) return
        setAttachments((current) => [
          ...current,
          { id: uploaded.attachment.id, name: file.name, mime: file.type || undefined }
        ])
      }
    } catch (error) {
      if (ticket === uploadTicket.current) reportError(describeError(error, translateNow))
    } finally {
      uploadsInFlight.current = Math.max(0, uploadsInFlight.current - 1)
      if (uploadsInFlight.current === 0) {
        setUploading(false)
        if (fileRef.current) fileRef.current.value = ''
      }
    }
  }

  /**
   * Paste (or drag-drop) delivery: images and files land as attachments, text
   * keeps the browser's default insert. Only the file part of a mixed paste is
   * extracted — the runtime re-reads bytes from the uploaded attachment, so a
   * clipboard image never needs to inline into the draft.
   */
  const onPaste = (event: React.ClipboardEvent<HTMLTextAreaElement>): void => {
    const files = event.clipboardData?.files
    if (!files || files.length === 0) return
    event.preventDefault()
    void pickFiles(files)
  }

  /**
   * The drop target is the whole composer box: files released on the textarea,
   * the chip strip or the action rail all land as attachments, so a near-miss
   * never falls through to the webview (which would open the file). Non-file
   * drags keep the default so selected text still drags inside the textarea.
   * The gate mirrors the attach button: without a delivery channel (no thread
   * and not pendingStart) or while a command is in flight there is nothing to
   * attach to.
   */
  const onDragOver = (event: React.DragEvent<HTMLElement>): void => {
    if (inputDisabled || !Array.from(event.dataTransfer?.types ?? []).includes('Files')) return
    // Moving between children re-fires dragleave/dragover; only a pointer
    // that actually left the box clears the highlight.
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) return
    event.preventDefault()
    setDragOver(true)
  }

  const onDragLeave = (event: React.DragEvent<HTMLElement>): void => {
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) return
    setDragOver(false)
  }

  const onDrop = (event: React.DragEvent<HTMLElement>): void => {
    setDragOver(false)
    if (inputDisabled) return
    const files = event.dataTransfer?.files
    if (!files || files.length === 0) return
    event.preventDefault()
    void pickFiles(files)
  }

  const remove = (ids: string[]): void => {
    if (ids.length) setAttachments((current) => current.filter((item) => !ids.includes(item.id)))
  }
  return { attachments, remove, uploading, fileRef, pickFiles, onPaste, dragOver, dropTarget: { onDragOver, onDragLeave, onDrop } }
}

export type ComposerFiles = ReturnType<typeof useComposerAttachments>

export function ComposerAttachments({ files }: { files: ComposerFiles }): JSX.Element | null {
  const { t } = useI18n()
  const { attachments } = files
  if (!attachments.length) return null
  return (
    <div className="ark-composer__attachments" role="list" aria-label={t('canvas.composer.attachmentsAria')}>
      {attachments.map((picked) => (
        <span key={picked.id} className="ark-composer__attachment" role="listitem">
          <AttachmentThumb preview={picked} />
          <button
            type="button"
            className="ark-composer__dismiss"
            aria-label={t('canvas.composer.attachmentRemove', { name: picked.name })}
            onClick={() => files.remove([picked.id])}
          >
            ×
          </button>
        </span>
      ))}
      {attachments.some((picked) => /\.(png|jpe?g|gif|webp|bmp)$/i.test(picked.name)) ? (
        <span className="ark-composer__status">{t('canvas.composer.imageVisionHint')}</span>
      ) : null}
    </div>
  )
}
