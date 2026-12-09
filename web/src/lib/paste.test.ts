import { describe, expect, it, vi } from 'vitest'
import { pasteImage } from './paste'
import type { PendingImage } from './images'

const img: PendingImage = { name: 'a.png', media_type: 'image/png', data: 'AAAA', bytes: 3 } as PendingImage
const file = new Blob(['x'], { type: 'image/png' })

describe('pasteImage', () => {
  it('types the kept path and a space', async () => {
    const read = vi.fn().mockResolvedValue(img)
    const upload = vi.fn().mockResolvedValue({ path: '/sandbox/share/a.png' })
    expect(await pasteImage('p/T-1', file, { read, upload })).toEqual({ type: '/sandbox/share/a.png ' })
    expect(upload).toHaveBeenCalledWith('p/T-1', { name: 'a.png', media_type: 'image/png', data: 'AAAA' })
  })

  it('reports a failure as the terminal app does', async () => {
    const upload = vi.fn().mockRejectedValue(new Error('the runner is not running'))
    expect(await pasteImage('p/T-1', file, { read: vi.fn().mockResolvedValue(img), upload })).toEqual({
      error: 'image paste failed: the runner is not running',
    })
    expect(await pasteImage('p/T-1', file, { read: vi.fn().mockResolvedValue('too big'), upload })).toEqual({
      error: 'image paste failed: too big',
    })
  })
})
