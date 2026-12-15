import { describe, expect, it } from 'vitest'
import {
  LIFE,
  OWN,
  ToastQueue,
  announce,
  expiryPhrase,
  noteBoardAsked,
  notToastedAgain,
  overviewChanges,
  shouldNotify,
  tokenWarnings,
  claudeTokenWarnings,
  unownedChanges,
  type Toast,
} from './toasts'
import type { ProjectEntry, Status, Summary, Ticket } from './types'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

function tk(id: string, status: Status): Ticket {
  return {
    id,
    title: `title ${id}`,
    project: null,
    tags: [],
    priority: 'normal',
    status,
    created_at: '',
    attachments: [],
    history: [],
    description: '',
  }
}

const done = (n: number): Toast => ({ kind: 'done', text: `T-${n} done: x`, target: { ticket: `T-${n}` } })
const texts = (ts: Toast[]) => ts.map((t) => t.text)

function proj(name: string, token?: { days_left: number | null }): ProjectEntry {
  return { name, ...(token ? { github_token: { link: '', ...token } } : {}) } as unknown as ProjectEntry
}

describe('toasts', () => {
  it('a ticket entering one of the four statuses gives a toast', () => {
    const old = ['T-1', 'T-2', 'T-3', 'T-4'].map((id) => tk(id, 'working'))
    const blocked = tk('T-2', 'blocked')
    blocked.history = [{ at: '', actor: 'x', text: 'set status working → blocked: no disk' }]
    const next = [tk('T-1', 'needs_you'), blocked, tk('T-3', 'in_review'), tk('T-4', 'done')]
    const out = unownedChanges(old, next, new Map(), 0)
    expect(texts(out)).toEqual(['T-1 needs you: title T-1', 'T-2 blocked: no disk', 'T-3 in review: title T-3', 'T-4 done: title T-4'])
    expect(out.map((t) => t.kind)).toEqual(['needs_you', 'blocked', 'in_review', 'done'])
    expect(out[0].target).toEqual({ ticket: 'T-1' })
  })

  it('nothing for unchanged, new, removed or other statuses', () => {
    const old = [tk('T-1', 'working'), tk('T-2', 'working'), tk('T-3', 'done'), tk('T-4', 'working')]
    const next = [tk('T-1', 'working'), tk('T-2', 'queued'), tk('T-3', 'backlog'), tk('T-5', 'done')]
    expect(unownedChanges(old, next, new Map(), 0)).toEqual([])
  })

  it('five pushed show three newest first and the queue drains', () => {
    const q = new ToastQueue()
    const t0 = 1000
    for (let n = 1; n <= 5; n++) q.push(done(n), t0)
    expect(texts(q.shown(t0))).toEqual(['T-3 done: x', 'T-2 done: x', 'T-1 done: x'])
    expect(q.shown(t0 + 5000)).toHaveLength(3)
    q.tick(t0 + LIFE)
    expect(texts(q.shown(t0 + LIFE))).toEqual(['T-5 done: x', 'T-4 done: x'])
    expect(q.shown(t0 + LIFE + 5000)).toHaveLength(2)
    q.tick(t0 + 2 * LIFE)
    expect(q.shown(t0 + 2 * LIFE)).toEqual([])
  })

  it('clear and remove', () => {
    const q = new ToastQueue()
    const t0 = 1000
    for (let n = 1; n <= 4; n++) q.push(done(n), t0)
    q.remove(0)
    q.tick(t0)
    expect(texts(q.shown(t0))).toEqual(['T-4 done: x', 'T-2 done: x', 'T-1 done: x'])
    q.remove(7)
    expect(q.shown(t0)).toHaveLength(3)
    q.clear()
    expect(q.shown(t0)).toEqual([])
  })

  it('token warnings once per project', () => {
    const ps = [proj('a', { days_left: 3 }), proj('b', { days_left: 20 }), proj('c', { days_left: null }), proj('d'), proj('e', { days_left: 7 })]
    const warned = new Set<string>()
    const out = tokenWarnings(ps, warned)
    expect(texts(out)).toEqual(['GitHub token for a expires in 3 days', 'GitHub token for e expires in 7 days'])
    expect(out[0].kind).toBe('token_expiring')
    expect(out[0].target).toEqual({ project: 'a' })
    expect(tokenWarnings(ps, warned)).toEqual([])
  })

  it('a bad Claude token is toasted once each time it turns bad (claude_token_warnings)', () => {
    const bad = {
      running: true,
      reason: null,
      claude_tokens: {
        'claude-code': { state: 'bad' as const, checked_at: null, reason: '401 OAuth access token is invalid' },
        x: { state: 'ok' as const, checked_at: null, reason: 'OK' },
      },
    }
    const warned = new Set<string>()
    expect(claudeTokenWarnings(null, warned)).toEqual([])
    const out = claudeTokenWarnings(bad, warned)
    expect(texts(out)).toEqual(['Claude token for agents is not accepted: 401 OAuth access token is invalid'])
    expect(out[0].kind).toBe('claude_token')
    expect(out[0].target).toEqual({ claudeToken: 'claude-code' })
    expect(claudeTokenWarnings(bad, warned)).toEqual([])
    // An unknown result that keeps the warning (`warn`) is no new spell.
    const still = { running: true, reason: null, claude_tokens: { 'claude-code': { state: 'unknown' as const, checked_at: null, reason: 'x', warn: true } } }
    expect(claudeTokenWarnings(still, warned)).toEqual([])
    expect(claudeTokenWarnings(bad, warned)).toEqual([])
    const ok = { running: true, reason: null, claude_tokens: { 'claude-code': { state: 'ok' as const, checked_at: null, reason: 'OK', warn: false } } }
    expect(claudeTokenWarnings(ok, warned)).toEqual([])
    expect(claudeTokenWarnings(bad, warned)).toHaveLength(1)
  })

  it('the expiry text reads right for every count of days', () => {
    expect([5, 1, 0, -3].map(expiryPhrase)).toEqual(['expires in 5 days', 'expires in 1 day', 'expired', 'expired'])
  })

  it('own changes are skipped for five seconds', () => {
    const old = [tk('T-1', 'working'), tk('T-2', 'working')]
    const next = [tk('T-1', 'done'), tk('T-2', 'done')]
    const now = 100_000
    const touched = new Map([['T-1', now]])
    expect(texts(unownedChanges(old, next, touched, now + 4000))).toEqual(['T-2 done: title T-2'])
    expect(texts(unownedChanges(old, next, touched, now + OWN))).toEqual(['T-1 done: title T-1', 'T-2 done: title T-2'])
  })

  it('a blocked ticket with no history says no reason given', () => {
    expect(texts(unownedChanges([tk('T-9', 'working')], [tk('T-9', 'blocked')], new Map(), 0))).toEqual(['T-9 blocked: no reason given'])
  })

  it('notifies only when not in front and allowed', () => {
    expect(shouldNotify(true, 'granted')).toBe(false)
    expect(shouldNotify(false, 'default')).toBe(false)
    expect(shouldNotify(false, 'denied')).toBe(false)
    expect(shouldNotify(false, 'unsupported')).toBe(false)
    expect(shouldNotify(false, 'granted')).toBe(true)
    const one: Toast = { kind: 'done', text: 'one', target: { ticket: 'a' } }
    const two: Toast = { kind: 'done', text: 'two', target: { ticket: 'b' } }
    const posted: [string, string][] = []
    announce([one, two], false, 'granted', (t, b) => posted.push([t, b]))
    expect(posted).toEqual([['millhouse', 'one'], ['millhouse', 'two']])
    const none: [string, string][] = []
    announce([one, two], true, 'granted', (t, b) => none.push([t, b]))
    expect(none).toEqual([])
  })
})

describe('overviewChanges', () => {
  const ag = (status: Status) => ({ ticket: 'api/T-1', project: 'api', title: 'the title', status, since: '' })
  const comp = (name: string, state: Summary['state'], status: Status): Summary => ({ name, state, projects: [], agents: [ag(status)] })
  it('a question on another computer toasts, the board computer and a first load do not', () => {
    const old = [comp(HERE, 'local', 'working'), comp('mini', 'connected', 'working')]
    const next = [comp(HERE, 'local', 'working'), comp('mini', 'connected', 'needs_you')]
    expect(overviewChanges(old, next, HERE)).toEqual([
      { kind: 'needs_you', text: 'mini › api/T-1 needs you: the title', target: { computer: 'mini', ticket: 'api/T-1' } },
    ])
    expect(overviewChanges(old, next, 'mini')).toEqual([])
    expect(overviewChanges([comp('mini', 'off', 'working')], next, HERE)).toEqual([])
    expect(overviewChanges([], next, HERE)).toEqual([])
  })

  it('a question the board toasted is not toasted again after a switch, and is once it is asked again', () => {
    const asked = new Set<string>()
    const board: Toast = { kind: 'needs_you', text: 'api/T-1 needs you: the title', target: { ticket: 'api/T-1' } }
    noteBoardAsked(asked, 'mini', [board])
    // the board moved to this Mac before the overview had the question
    const all = (status: Status) => [comp(HERE, 'local', 'working'), comp('mini', 'connected', status)]
    const again = overviewChanges(all('working'), all('needs_you'), HERE)
    expect(again).toHaveLength(1)
    expect(notToastedAgain(again, asked, all('needs_you'), HERE)).toEqual([])
    notToastedAgain([], asked, all('working'), HERE)
    expect(notToastedAgain(again, asked, all('needs_you'), HERE)).toEqual(again)
  })
})
