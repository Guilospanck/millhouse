import { describe, expect, it } from 'vitest'
import { addImages, dataUrl, imageLabel, imageType, MAX_IMAGE_BYTES, notesOf, readImage, sizeText, toApi, toBase64 } from './images'

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
const file = (bytes: number[] | Uint8Array, name?: string) => Object.assign(new Blob([new Uint8Array(bytes)]), name ? { name } : {})

describe('images', () => {
  it('are told by their bytes, never their name', () => {
    expect(imageType(new Uint8Array([...PNG, 1]))).toBe('image/png')
    expect(imageType(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe('image/jpeg')
    expect(imageType(new TextEncoder().encode('GIF89a..'))).toBe('image/gif')
    expect(imageType(new TextEncoder().encode('RIFF\0\0\0\0WEBPVP8 '))).toBe('image/webp')
    expect(imageType(new TextEncoder().encode('RIFF\0\0\0\0WAVE'))).toBeNull()
    expect(imageType(new TextEncoder().encode('%PDF-1.7'))).toBeNull()
  })

  it('are read as base64 with their name and size', async () => {
    const r = await readImage(file([...PNG, 120], 'shot.png'))
    expect(r).toEqual({ name: 'shot.png', media_type: 'image/png', data: btoa(String.fromCharCode(...PNG, 120)), bytes: 9 })
    const pasted = await readImage(file(PNG))
    expect(typeof pasted !== 'string' && pasted.name).toBe('pasted image')
    expect(typeof pasted !== 'string' && dataUrl(pasted)).toMatch(/^data:image\/png;base64,iVBORw0KGgo/)
    expect(await readImage(file([1, 2, 3], 'notes.png'))).toBe('notes.png is not a PNG, JPEG, GIF or WebP image')
    const big = new Uint8Array(MAX_IMAGE_BYTES + 1)
    big.set(PNG)
    expect(await readImage(file(big, 'big.png'))).toBe('big.png is 3.8 MB; an image is at most 3840 KB')
  })

  it('are at most four a message, the first refusal said', async () => {
    const one = file(PNG, 'a.png')
    const four = await addImages([], [one, one, one, one])
    expect(four.images).toHaveLength(4)
    expect(four.error).toBeNull()
    const five = await addImages(four.images, [one])
    expect(five.images).toHaveLength(4)
    expect(five.error).toBe('a message carries at most 4 images')
    const bad = await addImages([], [one, file([0], 'x.txt'), one])
    expect(bad.images).toHaveLength(1)
    expect(bad.error).toBe('x.txt is not a PNG, JPEG, GIF or WebP image')
  })

  it('go to the server as name, type and data, and show as name and size', async () => {
    const { images } = await addImages([], [file(PNG, 'a.png')])
    expect(toApi(images)).toEqual([{ name: 'a.png', media_type: 'image/png', data: toBase64(new Uint8Array(PNG)) }])
    expect(notesOf(images)).toEqual([{ name: 'a.png', bytes: 8 }])
    expect(imageLabel({ name: 'shot.png', bytes: 120 * 1024 })).toBe('[image: shot.png 120 KB]')
    expect(sizeText(2_516_582)).toBe('2.4 MB')
    // a large file encodes whole
    const big = new Uint8Array(200_000).fill(7)
    expect(atob(toBase64(big)).length).toBe(200_000)
  })
})
