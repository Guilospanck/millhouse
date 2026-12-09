import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  MAX_FRAME,
  backoff,
  chunks,
  debounce,
  focusFrame,
  nextStep,
  ownsSize,
  parseServerText,
  resizeFrame,
  watchWindowFocus,
  wsUrl,
} from './terminal'
import { ApiError, openTerminal } from './api'

describe('wsUrl', () => {
  it('uses ws on http and wss on https', () => {
    expect(wsUrl({ protocol: 'http:', host: 'h:1' }, '/ws/terminal/n')).toBe('ws://h:1/ws/terminal/n')
    expect(wsUrl({ protocol: 'https:', host: 'h' }, '/ws/terminal/n')).toBe('wss://h/ws/terminal/n')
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

describe('debounce', () => {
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
