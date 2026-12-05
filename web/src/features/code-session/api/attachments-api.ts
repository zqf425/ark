/**
 * Attachment surface (`/v1/attachments`).
 *
 * Upload is a Base64 JSON POST; the runtime validates size and mime. The
 * returned attachment id rides with the next turn start (`attachment_ids`).
 */
import type { AttachmentUploadRequest, AttachmentUploadResponse } from '../../../shared/contracts'
import { buildUrl, readToken } from '../../../shared/api/client'
import { post } from '../../../shared/api/client'

/** `POST /v1/attachments`. */
export function uploadAttachment(request: AttachmentUploadRequest): Promise<AttachmentUploadResponse> {
  return post<AttachmentUploadResponse>('/v1/attachments', request)
}

/**
 * `POST /v1/threads/{id}/attachments` — authorize the attachment for the
 * thread. Idempotent server-side; a turn start rejects unassociated ids, so
 * this must land before the turn request.
 */
export function associateAttachment(threadId: string, attachmentId: string): Promise<void> {
  return post<void>(`/v1/threads/${threadId}/attachments`, { attachment_id: attachmentId })
}

/**
 * Object URLs for attachment bytes (`GET /v1/attachments/{id}/content`).
 *
 * Every runtime route sits behind the bearer token, so a plain `<img>` URL can
 * never authenticate; the bytes ride the authenticated fetch like `exportThread`
 * and turn into a `blob:` URL. Production CSP allows `blob:` images but not a
 * cross-origin runtime URL in `img-src`, which makes this the one portable path.
 *
 * Callers acquire and release: one in-flight request per attachment id serves
 * every concurrent caller (a thumbnail re-rendered per streamed token used to
 * start a new request each time and orphan a new blob URL), and the URL is
 * revoked once the last holder releases it so a long session does not keep
 * blobs for previews the user scrolled past.
 */
type Entry = { refs: number; url: string | null; pending: Promise<string> | null }

const entries = new Map<string, Entry>()

async function load(attachmentId: string): Promise<string> {
  const token = readToken()
  const headers: Record<string, string> = {}
  if (token) headers.authorization = `Bearer ${token}`
  const response = await fetch(buildUrl(`/v1/attachments/${attachmentId}/content`), { headers })
  if (!response.ok) throw new Error(`HTTP ${response.status}`)
  return URL.createObjectURL(await response.blob())
}

/**
 * A cached object URL for one attachment. Every call must be paired with
 * [`releaseAttachmentObjectUrl`].
 */
export function fetchAttachmentObjectUrl(attachmentId: string): Promise<string> {
  let entry = entries.get(attachmentId)
  if (!entry) {
    entry = { refs: 0, url: null, pending: null }
    entries.set(attachmentId, entry)
  }
  const current = entry
  current.refs += 1
  if (current.url !== null) return Promise.resolve(current.url)
  if (current.pending === null) {
    current.pending = load(attachmentId).then(
      (url) => {
        current.pending = null
        // A release that emptied the entry while the request was in flight
        // already dropped it: nobody can show the bytes, so free them now.
        if (entries.get(attachmentId) !== current) {
          URL.revokeObjectURL(url)
          return url
        }
        current.url = url
        return url
      },
      (error: unknown) => {
        current.pending = null
        // A failed load must not stay cached: the next holder retries it.
        if (entries.get(attachmentId) === current) entries.delete(attachmentId)
        throw error
      }
    )
  }
  return current.pending
}

/** Drop one holder; the last one revokes the URL and empties the entry. */
export function releaseAttachmentObjectUrl(attachmentId: string): void {
  const entry = entries.get(attachmentId)
  if (!entry) return
  entry.refs -= 1
  if (entry.refs > 0) return
  entries.delete(attachmentId)
  if (entry.url !== null) URL.revokeObjectURL(entry.url)
}
