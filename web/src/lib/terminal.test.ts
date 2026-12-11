import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  MAX_FRAME,
  backoff,
  chunks,
  debounce,
  focusFrame,
  MIN_FONT,
  nextStep,
  ownsSize,
  parseServerText,
  resizeFrame,
  scaledFont,
  watchWindowFocus,
  wsUrl,
} from './terminal'
import { ApiError, openTerminal } from './api'

describe('wsUrl', () => {
  it('uses ws on http and wss on https', () => {
    expect(wsUrl({ protocol: 'http:', host: 'h:1' }, '/ws/terminal/n')).toBe('ws://h:1/ws/terminal/n')
    expect(wsUrl({ protocol: 'https:', host: 'h' }, '/ws/terminal/n')).toBe('wss://h/ws/terminal/n')
  })
  it('a path never changes the host', () => {
    const loc = { protocol: 'http:', host: '127.0.0.1:7878' }
    for (const bad of ['@evil.example/x', '//evil.example/ws/x', 'http://evil.example/ws/x', 'ws/terminal/n']) {
      expect(() => wsUrl(loc, bad), bad).toThrow()
    }
  })
})

describe('resizeFrame', () => {
  it('builds the frame or rejects out of bounds', () => {
    expect(resizeFrame(100, 30)).toBe('{"type":"resize","cols":100,"rows":30}')
    expect(resizeFrame(1, 30)).toBeNull()
    expect(resizeFrame(501, 30)).toBeNull()
    expect(resizeFrame(100, 201)).toBeNull()
  })
})

describe('focusFrame', () => {
  it('builds the frame', () => {
    expect(focusFrame(true)).toBe('{"type":"focus","on":true}')
    expect(focusFrame(false)).toBe('{"type":"focus","on":false}')
  })
})

describe('ownsSize', () => {
  it('needs the session and the window in front', () => {
    expect(ownsSize(true, true)).toBe(true)
    expect(ownsSize(true, false)).toBe(false)
    expect(ownsSize(false, true)).toBe(false)
    expect(ownsSize(false, false)).toBe(false)
  })
})

describe('watchWindowFocus', () => {
  it('reports the focus now and on each window focus or blur, until stopped', () => {
    const win = new EventTarget()
    const seen: boolean[] = []
    const stop = watchWindowFocus(win, () => false, (f) => seen.push(f))
    expect(seen).toEqual([false])
    win.dispatchEvent(new Event('focus'))
    win.dispatchEvent(new Event('blur'))
    expect(seen).toEqual([false, true, false])
    stop()
    win.dispatchEvent(new Event('focus'))
    expect(seen).toEqual([false, true, false])
  })

  it('starts from hasFocus', () => {
    const seen: boolean[] = []
    watchWindowFocus(new EventTarget(), () => true, (f) => seen.push(f))
    expect(seen).toEqual([true])
  })
})

describe('parseServerText', () => {
  it('parses exit frames only', () => {
    expect(parseServerText('{"type":"exit","code":3}')).toEqual({ type: 'exit', code: 3 })
    expect(parseServerText('{"type":"exit","code":null}')).toEqual({ type: 'exit', code: null })
    expect(parseServerText('junk')).toBeNull()
    expect(parseServerText('{"type":"other"}')).toBeNull()
  })
})

describe('chunks', () => {
  it('splits 300000 bytes into 3 frames that join back', () => {
    const b = new Uint8Array(300000).map((_, i) => i % 251)
    const parts = chunks(b)
    expect(parts).toHaveLength(3)
    expect(parts.every((p) => p.length <= MAX_FRAME)).toBe(true)
    const joined = new Uint8Array(b.length)
    let at = 0
    for (const p of parts) {
      joined.set(p, at)
      at += p.length
    }
    expect(joined).toEqual(b)
  })
})

describe('backoff and nextStep', () => {
  it('doubles to a 10 s cap', () => {
    expect([0, 1, 2, 3, 4, 5].map(backoff)).toEqual([1000, 2000, 4000, 8000, 10000, 10000])
  })
  it('stops on 401, 409, 404 and retries otherwise', () => {
    expect(nextStep(401, 0)).toEqual({ kind: 'stop', message: 'The access token was refused. Reopen the page with a fresh token.' })
    expect(nextStep(409, 0)).toEqual({ kind: 'stop', message: 'No agent session for this ticket.' })
    expect(nextStep(404, 0)).toEqual({ kind: 'stop', message: 'Unknown ticket.' })
    expect(nextStep(503, 2)).toEqual({ kind: 'retry', ms: 4000 })
    expect(nextStep(null, 0)).toEqual({ kind: 'retry', ms: 1000 })
  })
})

describe('ownsSize with the keyboard inside the terminal', () => {
  it('owns when the DOM focus is in the terminal even without the parent saying so', () => {
    expect(ownsSize(false, true)).toBe(false)
    expect(ownsSize(false, true, true)).toBe(true)
    expect(ownsSize(false, false, true)).toBe(false)
  })
})

describe('debounce', () => {
  it('cancel drops a pending call', () => {
    const pending = new Map<number, () => void>()
    let next = 1
    const timer = {
      set: ((f: () => void) => {
        pending.set(next, f)
        return next++
      }) as unknown as typeof setTimeout,
      clear: ((h: number) => void pending.delete(h)) as unknown as typeof clearTimeout,
    }
    const f = vi.fn()
    const d = debounce(f, 100, timer)
    d()
    d.cancel()
    pending.forEach((fire) => fire())
    expect(f).not.toHaveBeenCalled()
  })

  it('calls once, with the last args, after a burst', () => {
    const pending = new Map<number, () => void>()
    let next = 1
    const timer = {
      set: ((f: () => void) => {
        pending.set(next, f)
        return next++
      }) as unknown as typeof setTimeout,
      clear: ((h: number) => void pending.delete(h)) as unknown as typeof clearTimeout,
    }
    const f = vi.fn()
    const d = debounce(f, 100, timer)
    d(1)
    d(2)
    d(3)
    expect(f).not.toHaveBeenCalled()
    expect(pending.size).toBe(1)
    pending.forEach((fire) => fire())
    expect(f).toHaveBeenCalledTimes(1)
    expect(f).toHaveBeenCalledWith(3)
  })

  it('with no timer given, calls the global timers as plain functions (a browser refuses them as methods)', () => {
    const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout }
    const strict = (name: 'set' | 'clear') =>
      function (this: unknown, ...a: unknown[]) {
        if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation')
        return (real[name] as (...a: unknown[]) => unknown)(...a)
      }
    vi.stubGlobal('setTimeout', strict('set'))
    vi.stubGlobal('clearTimeout', strict('clear'))
    try {
      const f = vi.fn()
      const d = debounce(f, 1)
      expect(() => {
        d()
        d()
      }).not.toThrow()
    } finally {
      vi.unstubAllGlobals()
    }
  })
})

describe('openTerminal', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('posts the size with the bearer header and returns the path', async () => {
    vi.stubGlobal('location', { hash: '' })
    vi.stubGlobal('sessionStorage', { getItem: () => 'tok', setItem: () => {} })
    const fetchMock = vi.fn(async () => new Response(JSON.stringify({ path: '/ws/terminal/abc' }), { status: 200 }))
    vi.stubGlobal('fetch', fetchMock)
    expect(await openTerminal('bob/T-1', { cols: 100, rows: 30 })).toBe('/ws/terminal/abc')
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('/api/tickets/bob/T-1/terminal')
    expect(init.method).toBe('POST')
    expect(init.body).toBe('{"cols":100,"rows":30}')
    expect(new Headers(init.headers).get('Authorization')).toBe('Bearer tok')
  })

  it('keeps the HTTP status on the error', async () => {
    vi.stubGlobal('location', { hash: '' })
    vi.stubGlobal('sessionStorage', { getItem: () => 'tok', setItem: () => {} })
    vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ error: 'no session' }), { status: 409 }))
    const err = await openTerminal('bob/T-1', { cols: 80, rows: 24 }).catch((e) => e)
    expect(err).toBeInstanceOf(ApiError)
    expect(err.status).toBe(409)
    expect(err.message).toBe('no session')
  })
})

describe('size frames', () => {
  it('parses the window size and its owner', () => {
    expect(parseServerText('{"type":"size","cols":80,"rows":24,"owner":false}')).toEqual({ type: 'size', cols: 80, rows: 24, owner: false })
    expect(parseServerText('{"type":"size","cols":80,"rows":24,"owner":true}')).toEqual({ type: 'size', cols: 80, rows: 24, owner: true })
  })
  it('refuses a size without whole cols and rows', () => {
    expect(parseServerText('{"type":"size","cols":"80","rows":24,"owner":false}')).toBeNull()
    expect(parseServerText('{"type":"size","cols":1,"rows":24,"owner":false}')).toBeNull()
    expect(parseServerText('{"type":"size","owner":false}')).toBeNull()
  })
})

describe('scaledFont', () => {
  // The pane holds 160x40 cells at 12 px.
  const natural = { cols: 160, rows: 40 }
  it('shrinks the font so a bigger window fits whole', () => {
    // 200 cols need 160/200 of the width, 50 rows 40/50 of the height: 0.8 either way.
    expect(scaledFont(12, natural, { cols: 200, rows: 50 })).toBe(9.5)
    // The tighter side decides: 320 cols need half the font.
    expect(scaledFont(12, natural, { cols: 320, rows: 50 })).toBe(6)
  })
  it('grows the font so a smaller window fills the pane, up to twice the size', () => {
    expect(scaledFont(12, natural, { cols: 120, rows: 30 })).toBe(16)
    expect(scaledFont(12, natural, { cols: 40, rows: 10 })).toBe(24)
  })
  it('keeps the font for a window of the pane\'s own size', () => {
    expect(scaledFont(12, natural, natural)).toBe(12)
  })
  it('never goes under the smallest font, and keeps the font when a size is unknown', () => {
    expect(scaledFont(12, natural, { cols: 500, rows: 200 })).toBe(MIN_FONT)
    expect(scaledFont(12, { cols: 0, rows: 0 }, { cols: 80, rows: 24 })).toBe(12)
  })
})
