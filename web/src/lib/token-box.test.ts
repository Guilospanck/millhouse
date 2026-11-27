import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { storeGithubToken } from './api'
import { blockedText, errorText, ownerRepo, safeLink, steps, summary, tokenToSend, why } from './token-box'

describe('steps copy', () => {
  it('steps copy matches the terminal app (step 1 names the button)', () => {
    expect(steps('o/r')).toEqual([
      "1. open GitHub's page with the button below (filled in: 30 days, Contents, Pull requests and Workflows read and write)",
      '2. under Repository access pick Only select repositories and choose o/r',
      '3. create it and copy it',
      '4. paste it here and press enter',
    ])
  })
  it('summary matches the terminal app', () => {
    expect(summary({ queued: [], not_queued: [] })).toBe('token stored')
    expect(summary({ queued: ['a'], not_queued: [] })).toBe('token stored · ticket queued')
    expect(summary({ queued: ['a', 'b'], not_queued: [{ id: 'c', error: 'x' }] })).toBe(
      'token stored · 2 tickets queued · 1 not queued',
    )
  })
})

describe('helpers', () => {
  it('reads owner/repo and allows only github links', () => {
    expect(ownerRepo('https://github.com/o/r.git')).toBe('o/r')
    expect(ownerRepo('https://example.com/o/r')).toBeNull()
    expect(safeLink('https://github.com/settings/x')).toBe('https://github.com/settings/x')
    expect(safeLink('javascript:alert(1)')).toBeNull()
    expect(safeLink('https://github.com.evil.io/x')).toBeNull()
  })
  it('trims and refuses an empty field', () => {
    expect(tokenToSend('  tok-test \n')).toBe('tok-test')
    expect(tokenToSend('   ')).toBeNull()
  })
})

describe('why the box opened', () => {
  const h = (text: string, actor = 'runner') => ({ at: '2026-01-01T00:00:00Z', actor, text })
  const info = (days_left: number | null) => ({ link: 'https://github.com/', days_left })
  it('reads the blocked reason without its head, like the terminal app', () => {
    const history = [h('set status working → blocked: no GitHub token for acme/foo')]
    expect(blockedText(history)).toBe('no GitHub token for acme/foo')
    expect(why(info(null), blockedText(history))).toBe('no token is stored for this repo yet')
  })
  it('a refused token with no record says refused, not missing', () => {
    const history = [h('set status working → blocked: clone failed'), h('a comment', 'me')]
    expect(blockedText(history)).toBe('clone failed')
    expect(why(info(null), blockedText(history))).toBe('GitHub refused the stored token')
    expect(why(info(30), 'x')).toBe('GitHub refused the stored token')
    expect(why(info(3), 'x')).toBe('the stored token expires in 3 days')
    expect(why(info(0), 'x')).toBe('the stored token has expired')
  })
})

describe('storeGithubToken', () => {
  const calls: { url: string; init: RequestInit }[] = []
  let reply: () => Response
  beforeEach(() => {
    calls.length = 0
    vi.stubGlobal('location', { hash: '#token=api-test' })
    vi.stubGlobal('sessionStorage', { setItem() {}, getItem: () => null })
    vi.stubGlobal('history', { replaceState() {} })
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      calls.push({ url, init })
      return reply()
    })
  })
  afterEach(() => vi.unstubAllGlobals())

  it('storeGithubToken posts the trimmed token with the bearer and returns queued ids', async () => {
    reply = () => new Response(JSON.stringify({ queued: ['t1'], not_queued: [] }), { status: 200 })
    const r = await storeGithubToken('my proj', '  tok-test\n')
    expect(r.queued).toEqual(['t1'])
    expect(calls[0].url).toBe('/api/projects/my%20proj/github-token')
    expect(calls[0].url).not.toContain('tok-test')
    expect(new Headers(calls[0].init.headers).get('Authorization')).toBe('Bearer api-test')
    expect(calls[0].init.method).toBe('POST')
    expect(JSON.parse(calls[0].init.body as string)).toEqual({ token: 'tok-test' })
  })

  it('error text is shown without the token', async () => {
    reply = () =>
      new Response(JSON.stringify({ error: 'checking the token: bad tok-test' }), { status: 400 })
    const e = await storeGithubToken('p', 'tok-test').catch((x) => x)
    expect(e.message).toContain('checking the token')
    expect(errorText(e, 'tok-test')).not.toContain('tok-test')
    expect(errorText(new Error('x'), '')).toBe('x')
  })
})
