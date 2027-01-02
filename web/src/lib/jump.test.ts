import { describe, expect, it } from 'vitest'
import { commands, filterBySearch, jumpSel, matchesSearch, results, sectionName, type JumpCtx } from './jump'
import type { ProjectEntry, RunnerStatus, Status, Ticket, TicketEntry } from './types'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

const tk = (id: string, status: Status, o: Partial<Ticket> = {}): Ticket =>
  ({ id, title: 'title one', project: 'p', status, tags: [], history: [], ...o }) as unknown as Ticket
const pe = (name: string): ProjectEntry =>
  ({ name, context: 'work', repo_url: null, description: null, counts: {} }) as unknown as ProjectEntry
const ctx = (o: Partial<JumpCtx> = {}): JumpCtx => ({
  tickets: [],
  projects: [pe('a'), pe('b')],
  project: null,
  keyed: null,
  agentSel: null,
  runner: null,
  ...o,
})
const names = (c: JumpCtx) => commands(c).map((x) => x.name)

describe('commands while the board is off', () => {
  it('lists only what does not act on the board', () => {
    const names = (off: boolean) => commands(ctx({ off })).map((c) => c.name)
    expect(names(false)).toContain('new ticket')
    const off = names(true)
    for (const gone of ['new ticket', 'new project', 'search', 'claude token', 'contexts']) expect(off).not.toContain(gone)
    for (const kept of ['keys', 'add computer']) expect(off).toContain(kept)
  })
})

describe('commands', () => {
  it('commands for a backlog ticket with a project filter', () => {
    const t = tk('p/T-0001', 'backlog')
    expect(names(ctx({ tickets: [t], project: 'p', keyed: t, projects: [pe('p')] }))).toEqual([
      'new ticket',
      'new project',
      'edit playbook',
      'toolchains for p',
      'open the repository of p',
      'open p/T-0001',
      'edit p/T-0001',
      'queue p/T-0001',
      'move p/T-0001 to queued',
      'move p/T-0001 to done',
      'refresh the claude setup in the sandboxes',
      'search',
      'contexts',
      'keys',
      'claude token',
      'add computer',
    ])
  })
  it('a working ticket offers hand back and ask before', () => {
    const t = tk('p/T-0002', 'working')
    const runner = { running: true, reason: null, tickets: [{ id: 'p/T-0002', held: true }] } as unknown as RunnerStatus
    const n = names(ctx({ tickets: [t], keyed: t, runner }))
    expect(n).toContain('hand p/T-0002 back to millhouse')
    expect(n).toContain('ask before each step off (p/T-0002)')
    expect(n.some((x) => x.startsWith('queue') || x.startsWith('move'))).toBe(false)
  })
  it('needs you and session commands', () => {
    const t = tk('p/T-0003', 'needs_you')
    const runner = { running: true, reason: null, chat: { 'p/T-0003': { session_id: 's' } } } as unknown as RunnerStatus
    const c = commands(ctx({ tickets: [t], agentSel: 'p/T-0003', runner }))
    expect(c.find((x) => x.name === 'next ticket that needs you')?.section).toEqual({ kind: 'goto' })
    expect(c.find((x) => x.name === "go into p/T-0003's session")?.section).toEqual({ kind: 'ticket', id: 'p/T-0003' })
  })
})

describe('results', () => {
  it('every word must match, section names count', () => {
    const c = ctx({ tickets: [tk('p/T-0001', 'backlog')] })
    expect(results('go to b', c).map((r) => r.line)).toEqual(['project b'])
    expect(results('proj', c).filter((r) => r.item.kind === 'project')).toEqual([])
    expect(results('keys', c).map((r) => r.line)).toEqual(['keys'])
    expect(results('', c).some((r) => r.item.kind === 'ticket')).toBe(false)
    const r = results('T-0001', c)
    expect(r.find((x) => x.item.kind === 'ticket')).toMatchObject({ line: 'p/T-0001  title one', section: { kind: 'goto' } })
  })
  it('sorts by section rank', () => {
    const t = tk('p/T-0001', 'backlog')
    const ranks = results('', ctx({ tickets: [t], keyed: t })).map((r) => sectionName(r.section).split(' ')[0])
    const order = ranks.filter((r, i) => r !== ranks[i - 1])
    expect(order).toEqual(['Ticket', 'Project', 'Go', 'Millhouse'])
    const v = results('', ctx({ tickets: [t], keyed: t, view: { visible: ['board'], zoom: null, changed: false } }))
    expect(sectionName(v[0].section)).toBe('View')
    expect(ranks[0]).toBe('Ticket')
    expect(ranks.at(-1)).toBe('Millhouse')
  })
})

describe('the view commands', () => {
  const base: JumpCtx = { tickets: [], projects: [], project: null, keyed: null, agentSel: null, runner: null }
  const all = ['projects', 'board', 'agents', 'drawer'] as const
  const view = (visible: readonly string[], zoom: string | null = null, changed = false) =>
    commands({ ...base, view: { visible: [...visible] as never, zoom: zoom as never, changed } }).filter((c) => c.section.kind === 'view')
  it('under View, first in the box: hide what is shown, show what is hidden, zoom, as in the terminal app', () => {
    expect(view(all).map((c) => c.name)).toEqual([
      'hide projects',
      'hide board',
      'hide agents',
      'hide details',
      'zoom projects',
      'zoom board',
      'zoom agents',
      'zoom details',
    ])
    expect(view(['board', 'agents']).map((c) => c.name)).toEqual(['show projects', 'hide board', 'hide agents', 'show details', 'zoom board', 'zoom agents'])
    expect(view(['board']).map((c) => c.name)).toEqual(['show projects', 'show agents', 'show details', 'zoom board'])
    expect(view(all).find((c) => c.name === 'hide details')).toMatchObject({ act: 'Hide', part: 'drawer' })
    expect(results('zoom board', { ...base, view: { visible: [...all], zoom: null, changed: false } })[0]).toMatchObject({
      section: { kind: 'view' },
      item: { kind: 'command', act: 'Zoom', part: 'board' },
    })
  })
  it('unzoom shows only while zoomed, reset only when the view differs from the default', () => {
    expect(view(all).map((c) => c.name)).not.toContain('unzoom')
    expect(view(all).map((c) => c.name)).not.toContain('reset view to default')
    expect(view(all, 'board').find((x) => x.name === 'unzoom')?.act).toBe('Unzoom')
    expect(view(all, 'board').map((c) => c.name)).not.toContain('zoom board')
    expect(view(all, null, true).find((x) => x.name === 'reset view to default')?.act).toBe('LayoutReset')
  })
  it('none on the narrow page, whose parts are fixed', () => {
    expect(commands(base).some((c) => c.section.kind === 'view')).toBe(false)
  })
})

describe('jumpSel and search', () => {
  it('jump selection keys', () => {
    expect(jumpSel(0, 5, 'ArrowDown', false)).toBe(1)
    expect(jumpSel(4, 5, 'Tab', false)).toBe(4)
    expect(jumpSel(0, 5, 'Tab', true)).toBe(0)
    expect(jumpSel(0, 30, 'PageDown', false)).toBe(12)
    expect(jumpSel(3, 5, 'End', false)).toBe(4)
    expect(jumpSel(3, 0, 'ArrowDown', false)).toBe(0)
  })
  it('search matches id or title', () => {
    const t = tk('p/T-0001', 'backlog')
    expect(matchesSearch(t, 't-0001')).toBe(true)
    expect(matchesSearch(t, 'ONE')).toBe(true)
    expect(matchesSearch(t, 'zzz')).toBe(false)
    expect(matchesSearch(t, '')).toBe(true)
  })
  it('filterBySearch keeps the matching tickets and drops broken files while a query is set', () => {
    const a = { kind: 'ok', ticket: tk('p/T-0001', 'backlog'), problems: [] } as unknown as TicketEntry
    const b = { kind: 'ok', ticket: tk('p/T-0002', 'backlog', { title: 'other' }), problems: [] } as unknown as TicketEntry
    const broken = { kind: 'broken', id: 'p/T-0003', error: 'bad' } as unknown as TicketEntry
    expect(filterBySearch([a, b, broken], '')).toEqual([a, b, broken])
    expect(filterBySearch([a, b, broken], 'other')).toEqual([b])
  })
})

describe('computers in the jump box', () => {
  const c = ctx({ computers: [HERE, 'mini', 'Office Mac'], computer: 'mini' })
  it('`computer <name>` for each, this Mac first, as in the terminal app', () => {
    const r = results('computer', c).filter((x) => x.item.kind === 'computer')
    expect(r.map((x) => x.line)).toEqual([`computer ${HERE}`, 'computer mini', 'computer Office Mac'])
    expect(r[1]).toMatchObject({ section: { kind: 'goto' }, item: { kind: 'computer', name: 'mini' } })
    expect(results('office', c).map((x) => x.line)).toEqual(['computer Office Mac', 'remove computer Office Mac'])
  })
  it('add, and remove for every computer but this Mac', () => {
    const r = results('computer', c).filter((x) => x.section.kind === 'millhouse')
    expect(r.map((x) => x.line)).toEqual(['add computer', 'remove computer mini', 'remove computer Office Mac'])
    expect(r[1].item).toEqual({ kind: 'removeComputer', name: 'mini' })
    expect(results('add computer', ctx()).map((x) => x.item)).toEqual([{ kind: 'command', act: 'AddComputer' }])
  })
  it('contexts opens the contexts box, as in the terminal app', () => {
    expect(results('contexts', ctx())[0]).toMatchObject({ section: { kind: 'millhouse' }, item: { kind: 'command', act: 'Contexts' } })
  })
  it('claude token opens the Claude token box, as in the terminal app', () => {
    expect(results('claude token', ctx())[0]).toMatchObject({ section: { kind: 'millhouse' }, item: { kind: 'command', act: 'ClaudeToken' } })
  })
})
