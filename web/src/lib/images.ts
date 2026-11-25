// Images sent with a message: told by their bytes, checked as the server checks them, and
// carried as base64. The data stays in the composer; the live view only ever shows a name
// and a size.

/** Most images one message carries (the server's limit). */
export const MAX_IMAGES = 4
/** The largest image, in bytes: its base64 is then 5 MiB, the Claude API's limit. */
export const MAX_IMAGE_BYTES = ((5 * 1024 * 1024) / 4) * 3

/** An image in the composer. */
export interface PendingImage {
  name: string
  media_type: string
  /** The file, base64. */
  data: string
  bytes: number
}

/** An image as a message row shows it. */
export interface ImageNote {
  name: string
  bytes: number
}

const starts = (b: Uint8Array, sig: number[], at = 0) => sig.every((x, i) => b[at + i] === x)
const ascii = (s: string) => [...s].map((c) => c.charCodeAt(0))

/** The media type of an image Claude accepts, told by its first bytes; `null` for any other file. */
export function imageType(b: Uint8Array): string | null {
  if (starts(b, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return 'image/png'
  if (starts(b, [0xff, 0xd8, 0xff])) return 'image/jpeg'
  if (starts(b, ascii('GIF87a')) || starts(b, ascii('GIF89a'))) return 'image/gif'
  if (b.length >= 12 && starts(b, ascii('RIFF')) && starts(b, ascii('WEBP'), 8)) return 'image/webp'
  return null
}

/** `120 KB`, `2.4 MB`: as the terminal app and the server write a size. */
export function sizeText(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

/** What a message row shows for an image. */
export const imageLabel = (i: ImageNote): string => `[image: ${i.name} ${sizeText(i.bytes)}]`

export function toBase64(b: Uint8Array): string {
  let s = ''
  for (let i = 0; i < b.length; i += 0x8000) s += String.fromCharCode(...b.subarray(i, i + 0x8000))
  return btoa(s)
}

/** A thumbnail's source for an image in the composer. */
export const dataUrl = (i: PendingImage): string => `data:${i.media_type};base64,${i.data}`

/**
 * Read `file` as an image for the composer, `pasted image` when it has no name; the reason
 * as a string when it is not one that can be sent.
 */
export async function readImage(file: Blob & { name?: string }): Promise<PendingImage | string> {
  const name = file.name && file.name.trim() ? file.name : 'pasted image'
  if (file.size > MAX_IMAGE_BYTES) return `${name} is ${sizeText(file.size)}; an image is at most ${MAX_IMAGE_BYTES / 1024} KB`
  const b = new Uint8Array(await file.arrayBuffer())
  const media_type = imageType(b)
  if (!media_type) return `${name} is not a PNG, JPEG, GIF or WebP image`
  return { name, media_type, data: toBase64(b), bytes: b.length }
}

/** `have` with the images of `files` added, at most `MAX_IMAGES` in all, and the first reason one was not. */
export async function addImages(have: PendingImage[], files: Iterable<Blob & { name?: string }>): Promise<{ images: PendingImage[]; error: string | null }> {
  const images = [...have]
  for (const f of files) {
    if (images.length >= MAX_IMAGES) return { images, error: `a message carries at most ${MAX_IMAGES} images` }
    const r = await readImage(f)
    if (typeof r === 'string') return { images, error: r }
    images.push(r)
  }
  return { images, error: null }
}

/** The images as the server takes them. */
export const toApi = (images: PendingImage[]) => images.map(({ name, media_type, data }) => ({ name, media_type, data }))

/** What a sent message's row shows of its images. */
export const notesOf = (images: PendingImage[]): ImageNote[] => images.map(({ name, bytes }) => ({ name, bytes }))
