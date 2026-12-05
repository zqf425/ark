/**
 * Read a picked image file into a data URL the chat backdrop can persist.
 *
 * A backdrop is a full-bleed background, not an asset: it is downscaled to a
 * sane long edge and re-encoded as JPEG so a phone photo cannot eat the whole
 * `localStorage` quota. The caller decides what to do with a rejection; nothing
 * here writes storage.
 */
import { BACKDROP_IMAGE_MAX_CHARS } from '../i18n'

/** Longest edge kept, in device pixels. */
const MAX_EDGE = 1920
const JPEG_QUALITY = 0.82

export type BackdropImageResult =
  | { ok: true; dataUrl: string }
  | { ok: false; reason: 'unsupported' | 'read' | 'too-large' }

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => (typeof reader.result === 'string' ? resolve(reader.result) : reject(new Error('not a string')))
    reader.onerror = () => reject(reader.error ?? new Error('read failed'))
    reader.readAsDataURL(file)
  })
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image()
    image.onload = () => resolve(image)
    image.onerror = () => reject(new Error('decode failed'))
    image.src = src
  })
}

export async function readBackdropImage(file: File): Promise<BackdropImageResult> {
  if (!file.type.startsWith('image/')) return { ok: false, reason: 'unsupported' }
  let source: string
  let image: HTMLImageElement
  try {
    source = await readAsDataUrl(file)
    image = await loadImage(source)
  } catch {
    return { ok: false, reason: 'read' }
  }
  const scale = Math.min(1, MAX_EDGE / Math.max(image.naturalWidth, image.naturalHeight, 1))
  const width = Math.max(1, Math.round(image.naturalWidth * scale))
  const height = Math.max(1, Math.round(image.naturalHeight * scale))
  const canvas = document.createElement('canvas')
  canvas.width = width
  canvas.height = height
  const context = canvas.getContext('2d')
  if (!context) return { ok: false, reason: 'read' }
  context.drawImage(image, 0, 0, width, height)
  const dataUrl = canvas.toDataURL('image/jpeg', JPEG_QUALITY)
  if (dataUrl.length > BACKDROP_IMAGE_MAX_CHARS) return { ok: false, reason: 'too-large' }
  return { ok: true, dataUrl }
}
