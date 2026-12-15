import rust from '../../../src/tui/view/overlay.rs?raw'
import guideRs from '../../../src/computers/guide.rs?raw'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('./token', () => ({ getToken: () => 'tok' }))

import { addComputer, listComputers, listTickets, openTerminal, removeComputer } from './api'
import {
  SSH_GUIDE, addBody, isGuideKey, leaveShown, apiPath, checkSummary, chooseComputer, currentComputer, nameOk, sshOk, stepLine, wsPath,
} from './computer'
import { subscribe } from './events'
import { followLive } from './live'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

const fetchMock = vi.fn()

/** The page's localStorage, in memory (the tests run without a browser). */
class Mem {
  m = new Map<string, string>()
  getItem(k: string) {
    return this.m.get(k) ?? null
  }
  setItem(k: string, v: string) {
    this.m.set(k, v)
  }
  removeItem(k: string) {
    this.m.delete(k)
  }
  clear() {
    this.m.clear()
  }
}
let localStorage = new Mem()

beforeEach(() => {
  localStorage = new Mem()
  vi.stubGlobal('localStorage', localStorage)
  chooseComputer(null)
  fetchMock.mockReset()
  fetchMock.mockImplementation(async () => new Response(JSON.stringify({ path: '/ws/terminal/n1' })))
  vi.stubGlobal('fetch', fetchMock)
})
afterEach(() => chooseComputer(null))

const urls = () => fetchMock.mock.calls.map((c) => c[0] as string)

describe('base path', () => {
  it('this Mac keeps every path', () => {
    expect(apiPath('/api/tickets')).toBe('/api/tickets')
    expect(wsPath('/ws/terminal/abc')).toBe('/ws/terminal/abc')
  })

  it('another computer goes through the proxy, its name encoded', () => {
    expect(apiPath('/api/tickets', 'mini')).toBe('/api/computers/mini/proxy/tickets')
    expect(apiPath('/api/tickets/a%20b/T-1/live?job=x&after=2', 'Office Mac')).toBe(
      '/api/computers/Office%20Mac/proxy/tickets/a%20b/T-1/live?job=x&after=2',
    )
    expect(apiPath('/api/tickets', 'a/b')).toBe('/api/computers/a%2Fb/proxy/tickets')
    expect(wsPath('/ws/terminal/abc', 'mini')).toBe('/ws/computers/mini/terminal/abc')
  })

  it('a terminal path is rebuilt from the nonce only; anything else is refused', () => {
    for (const bad of [
      '@evil.example/x',
      '/ws/terminal/../../../terminal/n',
      '/ws/terminal/a/b',
      '/ws/terminal/',
      '/ws/terminal/a%2Fb',
      '//evil.example/ws/terminal/n',
      '/ws/terminal/' + 'x'.repeat(129),
      '/other/x',
    ]) {
      expect(() => wsPath(bad, 'mini'), bad).toThrow()
      expect(() => wsPath(bad, null), bad).toThrow()
    }
    expect(wsPath('/ws/terminal/ab_C-1', null)).toBe('/ws/terminal/ab_C-1')
  })

  it('the computers routes always stay on this server', () => {
    for (const p of ['/api/computers', '/api/computers/mini', '/api/computers?x=1']) {
      expect(apiPath(p, 'mini')).toBe(p)
    }
    // A path that only starts the same is not one of them.
    expect(apiPath('/api/computersx', 'mini')).toBe('/api/computers/mini/proxy/computersx')
    // Not an API path: left alone.
    expect(apiPath('/index.html', 'mini')).toBe('/index.html')
  })

  it('the overview routes are never relayed', () => {
    for (const p of ['/api/overview', '/api/overview/events']) {
      expect(apiPath(p, 'mini')).toBe(p)
      expect(apiPath(p, null)).toBe(p)
    }
    expect(apiPath('/api/overviewx', 'mini')).toBe('/api/computers/mini/proxy/overviewx')
  })

  it('the choice is remembered in localStorage and this Mac clears it', () => {
    chooseComputer('mini')
    expect(currentComputer()).toBe('mini')
    expect(localStorage.getItem('millhouse-computer')).toBe('mini')
    chooseComputer(HERE)
    expect(currentComputer()).toBeNull()
    expect(localStorage.getItem('millhouse-computer')).toBeNull()
  })

  it('a storage that throws does not stop the switch', () => {
    vi.stubGlobal('localStorage', {
      setItem: () => {
        throw new Error('quota')
      },
      removeItem: () => {
        throw new Error('blocked')
      },
    })
    chooseComputer('mini')
    expect(currentComputer()).toBe('mini')
    chooseComputer(null)
    expect(currentComputer()).toBeNull()
  })
})

describe('every request follows the chosen computer', () => {
  it('api calls, the event stream, the live feed and the terminal', async () => {
    chooseComputer('mini')
    await listTickets()
    expect(await openTerminal('web/T-0001', { cols: 80, rows: 24 })).toBe('/ws/terminal/n1')
    const stop = subscribe(() => {}, { fetch: fetchMock, delay: () => new Promise(() => {}) })
    const stop2 = followLive('web/T-0001', () => {}, { fetch: fetchMock, delay: () => new Promise(() => {}) })
    await new Promise((r) => setTimeout(r, 0))
    stop()
    stop2()
    expect(urls()).toEqual([
      '/api/computers/mini/proxy/tickets',
      '/api/computers/mini/proxy/tickets/web/T-0001/terminal',
      '/api/computers/mini/proxy/events',
      '/api/computers/mini/proxy/tickets/web/T-0001/live',
    ])
    // The page's own token only: the remote's never comes near the browser.
    for (const c of fetchMock.mock.calls) {
      expect(new Headers((c[1] as RequestInit).headers).get('Authorization')).toBe('Bearer tok')
    }
  })

  it('the computers routes go to this server whatever is shown', async () => {
    chooseComputer('mini')
    await listComputers()
    await addComputer({ name: 'box', ssh: 'me@box' })
    await removeComputer('Office Mac')
    expect(urls()).toEqual(['/api/computers', '/api/computers', '/api/computers/Office%20Mac'])
    expect(fetchMock.mock.calls[2][1].method).toBe('DELETE')
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ name: 'box', ssh: 'me@box' })
  })
})

describe('the add form', () => {
  it('names and ssh targets as the server takes them', () => {
    for (const ok of ['mini', 'Office Mac', 'box-2', 'a.b_c']) expect(nameOk(ok), ok).toBe(true)
    for (const bad of ['', ' ', '-x', '.x', 'a/b', 'x'.repeat(65), 'ü']) expect(nameOk(bad), bad).toBe(false)
    for (const ok of ['me@mini.local', 'mini', 'h:22']) expect(sshOk(ok), ok).toBe(true)
    for (const bad of ['', '-oProxyCommand=x', 'a b', 'a\tb', 'x'.repeat(256), 'a;id', '$(x)', 'a|b']) expect(sshOk(bad), bad).toBe(false)
  })

  it('the body leaves out empty programs and says anyway only when asked', () => {
    const f = { name: ' mini ', ssh: ' me@mini ', millhouse: '', osh: ' /opt/osh ', claude: '' }
    expect(addBody(f, false)).toEqual({ name: 'mini', ssh: 'me@mini', osh: '/opt/osh' })
    expect(addBody(f, true)).toEqual({ name: 'mini', ssh: 'me@mini', osh: '/opt/osh', anyway: true })
  })

  it('check lines and the summary', () => {
    expect(stepLine({ what: 'ssh', ok: true, text: 'logged in' })).toBe('✓ logged in')
    expect(stepLine({ what: 'ssh', ok: false, text: 'ssh needs a key' })).toBe('✗ ssh needs a key')
    expect(stepLine({ what: 'token', ok: null, text: 'x' })).toBe('· x')
    const failed = { ok: false, steps: [], advice: null }
    // the terminal app's words (computer_lines in src/tui/view/overlay.rs)
    expect(checkSummary(failed, false)).toBe('not saved: the check failed')
    expect(checkSummary(failed, true)).toBe('saved, although the check failed')
    expect(checkSummary({ ...failed, ok: true }, true)).toBe('saved')
    for (const ok of [true, false]) for (const saved of [true, false]) expect(rust).toContain(`"${checkSummary({ ...failed, ok }, saved)}"`)
  })
})

describe('the computer shown is gone', () => {
  const mac = { name: HERE, local: true }
  it('goes back to this Mac only when the file was read and lacks it', () => {
    expect(leaveShown([mac, { name: 'mini', local: false }], 'mini')).toBe(false)
    expect(leaveShown([mac], 'mini')).toBe(true)
    expect(leaveShown([mac], HERE)).toBe(false)
    expect(leaveShown([], 'mini')).toBe(false)
    // A file that cannot be read keeps the choice.
    expect(leaveShown([{ ...mac, computers_error: 'computers.toml: bad' }], 'mini')).toBe(false)
  })
})

describe('the ssh setup guide', () => {
  it("has the terminal app's lines, in its order", () => {
    const rs = [...guideRs.matchAll(/^ {4}"(.*)",$/gm)].map((m) => m[1])
    expect(rs).toEqual(SSH_GUIDE)
  })

  it('opens on ctrl-g only', () => {
    const k = (key: string, m: Partial<{ ctrlKey: boolean; metaKey: boolean; altKey: boolean }> = {}) =>
      isGuideKey({ key, ctrlKey: false, metaKey: false, altKey: false, ...m })
    expect(k('g', { ctrlKey: true })).toBe(true)
    expect(k('G', { ctrlKey: true })).toBe(true)
    expect(k('g')).toBe(false)
    expect(k('g', { metaKey: true })).toBe(false)
    expect(k('g', { ctrlKey: true, altKey: true })).toBe(false)
  })
})

describe('the name of this computer comes from the server', () => {
  afterEach(() => {
    setThisComputer(HERE)
    chooseComputer(null)
  })

  it('starts as a placeholder that no entry of computers.toml can be', async () => {
    const { THIS_PLACEHOLDER } = await import('./computer')
    expect(nameOk(THIS_PLACEHOLDER)).toBe(false)
  })

  it('the setter changes what everything that names this computer uses', async () => {
    const { thisComputer } = await import('./computer')
    const { usageTitle } = await import('./usage')
    const { agentRows } = await import('./agents')
    const { groupRows } = await import('./left')
    expect(setThisComputer('this - bob/Linux')).toBe(true)
    expect(setThisComputer('this - bob/Linux')).toBe(false)
    expect(setThisComputer('')).toBe(false)
    expect(thisComputer()).toBe('this - bob/Linux')
    // the usage title does not name this computer, but another one
    expect(usageTitle('this - bob/Linux')).not.toContain('·')
    expect(usageTitle(HERE)).toContain('·')
    // leaving: the computer shown is this one, so the page does not go back
    expect(leaveShown([{ name: 'this - bob/Linux', local: true }], 'this - bob/Linux')).toBe(false)
    expect(leaveShown([{ name: 'this - bob/Linux', local: true }], HERE)).toBe(true)
    // choosing this computer clears the stored choice
    chooseComputer('this - bob/Linux')
    expect(currentComputer()).toBeNull()
    // the default of the agent rows and the empty overview's group
    expect(agentRows([], null, [])).toEqual([])
    const g = groupRows([], { computer: 'this - bob/Linux', projects: [], tickets: [], runner: null, loaded: false, off: false }, { computer: 'this - bob/Linux', project: null, ticket: null }, 0)
    expect(JSON.stringify(g)).toContain('this - bob/Linux')
    // a name of the file may be anything but this one
    expect(nameOk('this - bob/Linux')).toBe(false)
  })
})
