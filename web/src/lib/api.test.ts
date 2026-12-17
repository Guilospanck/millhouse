import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('./token', () => ({ getToken: () => 'tok' }))

import {
  answerTicket, checkClaudeToken, deleteContext, getContext, putContext, putContextField, getCostToday, storeClaudeToken, getPlan, getPlaybook, getUsage, handBack, paneImage, putPlaybook,
  queue, refreshAgentSetup, removalPreview, removeProject, setAskBefore, setStatus, unqueue,
} from './api'
import { chooseComputer } from './computer'
import { ticketPath } from './ids'
import { touch, touched } from './own'

const fetchMock = vi.fn()

beforeEach(() => {
  touched.clear()
  fetchMock.mockReset()
  fetchMock.mockImplementation(async () => new Response(JSON.stringify({})))
  vi.stubGlobal('fetch', fetchMock)
})

const lastCall = () => {
  const [url, init] = fetchMock.mock.calls.at(-1) as [string, RequestInit]
  return { url, init, headers: new Headers(init.headers) }
}

describe('api client', () => {
  it('removeProject sends DELETE with confirm and code', async () => {
    await removeProject('bob', '3f9c')
    const { url, init, headers } = lastCall()
    expect(url).toBe('/api/projects/bob')
    expect(init.method).toBe('DELETE')
    expect(JSON.parse(init.body as string)).toEqual({ confirm: 'bob', code: '3f9c' })
    expect(headers.get('Content-Type')).toBe('application/json')
    expect(headers.get('Authorization')).toBe('Bearer tok')
  })

  it('a context is read, replaced and removed on its own route', async () => {
    await getContext('work')
    expect(lastCall().url).toBe('/api/contexts/work')
    await putContext('work', '[contexts.work]\n')
    let c = lastCall()
    expect(c.url).toBe('/api/contexts/work')
    expect(c.init.method).toBe('PUT')
    expect(JSON.parse(c.init.body as string)).toEqual({ text: '[contexts.work]\n' })
    await putContextField('work', 'image', 'x:1')
    c = lastCall()
    expect(c.url).toBe('/api/contexts/work/field')
    expect(c.init.method).toBe('PUT')
    expect(JSON.parse(c.init.body as string)).toEqual({ field: 'image', value: 'x:1' })
    await deleteContext('work')
    c = lastCall()
    expect(c.url).toBe('/api/contexts/work')
    expect(c.init.method).toBe('DELETE')
    chooseComputer('mini')
    try {
      await getContext('work')
      expect(lastCall().url).toBe('/api/computers/mini/proxy/contexts/work')
    } finally {
      chooseComputer(null)
    }
  })

  it('putPlaybook sends PUT with text', async () => {
    await putPlaybook('a b', 'x')
    const { url, init } = lastCall()
    expect(url).toBe('/api/projects/a%20b/playbook')
    expect(init.method).toBe('PUT')
    expect(JSON.parse(init.body as string)).toEqual({ text: 'x' })
  })

  it('paneImage posts the image under image', async () => {
    const image = { name: 'a.png', media_type: 'image/png', data: 'AA==' }
    await paneImage('p/T-0001', image)
    const { url, init } = lastCall()
    expect(url.endsWith('/pane-image')).toBe(true)
    expect(init.method).toBe('POST')
    expect(JSON.parse(init.body as string)).toEqual({ image })
  })

  it('GET routes', async () => {
    await getPlan('p/T-0001')
    expect(lastCall().url).toBe(`${ticketPath('p/T-0001')}/plan`)
    await getUsage()
    expect(lastCall().url).toBe('/api/usage')
    await getCostToday()
    expect(lastCall().url).toBe('/api/cost/today')
    await removalPreview('bob')
    expect(lastCall().url).toBe('/api/projects/bob/removal')
    await getPlaybook('bob')
    expect(lastCall().url).toBe('/api/projects/bob/playbook')
    await refreshAgentSetup('bob')
    expect(lastCall().url).toBe('/api/projects/bob/agent-setup')
    expect(lastCall().init.method).toBe('POST')
  })

  it('ticket changes touch the ticket', async () => {
    const id = 'p/T-0001'
    const changes: [string, () => Promise<unknown>][] = [
      ['queue', () => queue(id)],
      ['setStatus', () => setStatus(id, 'done')],
      ['unqueue', () => unqueue(id)],
      ['answerTicket', () => answerTicket(id, 'yes')],
      ['handBack', () => handBack(id)],
      ['setAskBefore', () => setAskBefore(id, true)],
    ]
    for (const [name, run] of changes) {
      touched.clear()
      await run()
      expect(typeof touched.get(id), name).toBe('number')
    }
  })

  it('touch forgets entries older than a minute', () => {
    touch('a', 0)
    touch('b', 60_001)
    expect(touched.has('a')).toBe(false)
    expect(touched.has('b')).toBe(true)
  })

  it('a Claude token goes only to this Mac; its check follows the board shown', async () => {
    await storeClaudeToken('claude-code', ' tok-test\n')
    let c = lastCall()
    expect(c.url).toBe('/api/claude-token')
    expect(JSON.parse(c.init.body as string)).toEqual({ provider: 'claude-code', token: 'tok-test', unchecked: false })
    await storeClaudeToken('claude-code', 'tok-test', true)
    expect(JSON.parse(lastCall().init.body as string)).toEqual({ provider: 'claude-code', token: 'tok-test', unchecked: true })
    chooseComputer('mini')
    try {
      fetchMock.mockClear()
      await expect(storeClaudeToken('claude-code', 'tok-test')).rejects.toThrow('a Claude token is pasted on its own computer')
      expect(fetchMock).not.toHaveBeenCalled()
      await checkClaudeToken('claude-code')
      c = lastCall()
      expect(c.url).toBe('/api/computers/mini/proxy/claude-token/check')
      expect(JSON.parse(c.init.body as string)).toEqual({ provider: 'claude-code' })
    } finally {
      chooseComputer(null)
    }
  })
})
