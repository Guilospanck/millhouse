import { describe, expect, it } from 'vitest'
import app from '../App.svelte?raw'
import list from './ProjectList.svelte?raw'
import { boardTitleParts, dotTone, groupNote, groupRows, leftRows, projectHint, rowKey, stepLeft, walkGroups, type BoardData } from './left'
import type { ProjectEntry, RunnerStatus, Status, Summary, Ticket } from './types'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

const proj = (name: string, over: Partial<ProjectEntry> = {}) =>
  ({ name, counts: { needs_you: 0, working: 0, blocked: 0 }, ...over }) as unknown as ProjectEntry
const t = (id: string, project: string, status: Status, over: Partial<Ticket> = {}) =>
  ({ id, project, status, title: id, created_at: '2026-01-01T00:00:00Z', priority: 'normal', ...over }) as Ticket
const runner = (ids: string[]) => ({ tickets: ids.map((id) => ({ id })) }) as unknown as RunnerStatus
const none = { project: null, ticket: null }

describe('the left part, as the terminal app draws it', () => {
  it('lists under each project the agents of its asking and working tickets', () => {
    const tickets = [t('a/1', 'a', 'working'), t('a/2', 'a', 'needs_you'), t('a/3', 'a', 'backlog'), t('b/1', 'b', 'working')]
    const rows = leftRows([proj('a'), proj('b')], tickets, runner(['a/1']), none)
    expect(rows.map((r) => r.name)).toEqual(['a', 'b'])
    expect(rows[0].agents).toEqual([
      { ticket: 'a/2', asking: true, runs: false },
      { ticket: 'a/1', asking: false, runs: true },
    ])
    expect(rows[1].agents).toEqual([{ ticket: 'b/1', asking: false, runs: false }])
  })

  it('says under a project that it needs an image, or what its image work is doing', () => {
    const rust = [{ id: 'rust', source: 'owner', state: 'needs_image' }] as never
    const waiting = [t('a/1', 'a', 'blocked', { blocked_kind: 'toolchain_image' })]
    const [a, b, c] = leftRows(
      [proj('a'), proj('b', { toolchains: rust }), proj('c', { image_work: { sandbox: 'mh-p-c', answer: 'build', image: 'i', step: 'build', running: true } })],
      waiting,
      null,
      none,
    )
    expect(a.image).toEqual({ warn: true, text: '⚠ needs an image', hint: true })
    expect(b.image).toEqual({ warn: true, text: '⚠ needs an image', hint: true })
    expect(c.image).toEqual({ warn: false, text: '🧰 building the image i…', hint: false })
    expect(list).toContain('r.image')
  })

  it('shows every project its status; only the selected one its key hints', () => {
    const rust = [{ id: 'rust', source: 'owner', state: 'needs_image' }] as never
    const gh = (n: string) =>
      proj(n, { toolchains: rust, repo_url: 'https://github.com/o/r', github_token: { link: 'l', days_left: null } } as never)
    const rows = (project: string) => leftRows([gh('a'), gh('b')], [], null, { project, ticket: null })
    for (const [pick, other] of [['a', 1], ['b', 0]] as const) {
      const r = rows(pick)
      expect(r.map((x) => x.image?.text)).toEqual(['⚠ needs an image', '⚠ needs an image'])
      expect(r.map((x) => x.imageHint)).toEqual(other === 1 ? [true, false] : [false, true])
      expect(r.map((x) => x.hint !== null)).toEqual(other === 1 ? [true, false] : [false, true])
      expect(r.map((x) => x.tokenNeeded)).toEqual(other === 1 ? [false, true] : [true, false])
    }
    expect(list).toContain('GitHub token needed')
    expect(list).toContain('r.imageHint')
  })

  it('another computer shows its projects the same statuses, without hints', () => {
    const other = {
      name: 'far',
      state: 'connected',
      projects: [{ name: 'p', needs_you: 0, working: 0, blocked: 0, token_missing: true, image: { warn: true, text: '⚠ needs an image' }, token_warn: '⚠ token expired' }],
      agents: [],
    } as unknown as Summary
    const board = { computer: HERE, projects: [], tickets: [], runner: null, loaded: false, off: false } as BoardData
    const [g] = groupRows([other], board, { computer: HERE, project: null, ticket: null })
    expect(g.rows[0]).toMatchObject({ tokenNeeded: true, image: { text: '⚠ needs an image' }, imageHint: false, warn: '⚠ token expired' })
  })

  it('marks a project whose ticket waits on the GitHub token, and one being removed', () => {
    const tickets = [t('a/1', 'a', 'blocked', { blocked_kind: 'github_token' })]
    const [a, b] = leftRows([proj('a'), proj('b', { removing: { step: 'files', started_at: '' } as never })], tickets, null, none)
    expect([a.token, a.removing, b.token, b.removing]).toEqual([true, false, false, true])
  })

  it('the token rows: the hint under the selected project with no ticket, the warning at 7 days or fewer', () => {
    const gh = (days_left: number | null) => proj('a', { repo_url: 'https://github.com/o/a', github_token: { link: 'l', days_left } } as never)
    expect(projectHint(gh(null))).toBe('t: set the GitHub token')
    expect(projectHint(gh(3))).toBe('t: renew the GitHub token')
    expect(projectHint(gh(20))).toBeNull()
    expect(leftRows([gh(null)], [], null, { project: 'a', ticket: null })[0].hint).toBe('t: set the GitHub token')
    expect(leftRows([gh(null)], [], null, { project: 'a', ticket: 'a/1' })[0].hint).toBeNull()
    expect(leftRows([gh(null)], [], null, none)[0].hint).toBeNull()
    expect(leftRows([gh(1)], [], null, none)[0].warn).toBe('⚠ token expires in 1 day')
    expect(leftRows([gh(0)], [], null, none)[0].warn).toBe('⚠ token expired')
    expect(leftRows([gh(8)], [], null, none)[0].warn).toBeNull()
  })

  it('j/k walk the project and agent rows, without wrapping', () => {
    const none = { computer: HERE, project: null, ticket: null }
    const groups = groupRows([sum(HERE, 'local')], board([proj('a'), proj('b')], [t('a/1', 'a', 'working')]), none)
    const rows = walkGroups(groups)
    expect(rows.map(rowKey)).toEqual([`${HERE}|a`, `${HERE}|@a/1`, `${HERE}|b`])
    const at = (project: string | null, ticket: string | null) => ({ computer: HERE, project, ticket })
    expect(stepLeft(rows, none, true)).toEqual({ computer: HERE, project: 'a' })
    expect(stepLeft(rows, none, false)).toEqual({ computer: HERE, project: 'b' })
    expect(stepLeft(rows, at('a', null), true)).toEqual({ computer: HERE, ticket: 'a/1', project: 'a' })
    expect(stepLeft(rows, at('a', 'a/1'), true)).toEqual({ computer: HERE, project: 'b' })
    expect(stepLeft(rows, at('b', null), true)).toEqual({ computer: HERE, project: 'b' })
    expect(stepLeft(rows, at('a', null), false)).toEqual({ computer: HERE, project: 'a' })
    expect(stepLeft([], none, true)).toBeNull()
  })
})

const sum = (name: string, state: Summary['state'], over: Partial<Summary> = {}): Summary => ({ name, state, projects: [], agents: [], ...over })
const board = (projects: ProjectEntry[], tickets: Ticket[], over: Partial<BoardData> = {}): BoardData => ({
  computer: HERE,
  projects,
  tickets,
  runner: null,
  loaded: true,
  off: false,
  ...over,
})

describe('the groups of every computer', () => {
  const now = Date.parse('2026-12-11T12:00:00Z')

  it('groupNote has the header words', () => {
    expect(groupNote(sum('a', 'local'), now)).toBe('local')
    expect(groupNote(sum('a', 'connected'), now)).toBe('ssh')
    expect(groupNote(sum('a', 'connecting'), now)).toBe('connecting…')
    expect(groupNote(sum('a', 'idle'), now)).toBe('connecting…')
    // the header dot: green when up, the working colour while connecting, red when off (`group_rows`)
    expect(['local', 'connected', 'connecting', 'idle', 'off', 'not_running'].map((st) => dotTone(st as Summary['state']))).toEqual(['up', 'up', 'connecting', 'connecting', 'off', 'off'])
    expect(list.match(/class="dot [^"]*"/g)?.length).toBe(2)
    expect(list.match(/class="dot \{dotTone\(g\.state\)\}"/g)?.length).toBe(2)
    expect(groupNote(sum('a', 'not_running'), now)).toBe('server not running')
    expect(groupNote(sum('a', 'off', { why: 'ssh needs a key' }), now)).toBe('ssh needs a key')
    expect(groupNote(sum('a', 'off', { seen: '2026-12-11T09:00:00Z' }), now)).toBe('off · seen 3h ago')
    expect(groupNote(sum('a', 'off'), now)).toBe('off')
  })

  it('groupRows draws every computer, the board one from its own data', () => {
    const mini = sum('mini', 'connected', {
      projects: [{ name: 'api', needs_you: 1, working: 2, blocked: 0, token_blocked: true }],
      agents: [
        { ticket: 'api/T-1', project: 'api', title: 't', status: 'needs_you', since: '2026-01-01T00:00:00Z', has_session: true },
        { ticket: 'api/T-2', project: 'api', title: 't', status: 'working', since: '2026-01-01T00:00:00Z', has_session: true },
        { ticket: 'api/T-3', project: 'api', title: 't', status: 'in_review', since: '2026-01-01T00:00:00Z', has_session: true },
      ],
    })
    const here = sum(HERE, 'local', { projects: [{ name: 'stale', needs_you: 0, working: 0, blocked: 0 }] })
    const box = sum('box', 'off', { projects: [{ name: 'old', needs_you: 9, working: 0, blocked: 0 }] })
    const sel = { computer: HERE, project: null, ticket: null }
    const g = groupRows([here, mini, box], board([proj('a')], []), sel, now)
    expect(g.map((x) => [x.name, x.note, x.on])).toEqual([
      [HERE, 'local', true],
      ['mini', 'ssh', true],
      ['box', 'off', false],
    ])
    expect(g[0].rows.map((r) => r.name)).toEqual(['a'])
    expect(g[2].rows).toEqual([])
    expect(g[1].rows[0]).toMatchObject({ name: 'api', token: true })
    expect(g[1].rows[0].marks.map((m) => `${m.glyph}${m.n}`)).toEqual(['◉1', '●2'])
    expect(g[1].rows[0].agents).toEqual([
      { ticket: 'api/T-1', asking: true, runs: false },
      { ticket: 'api/T-2', asking: false, runs: true },
    ])
  })

  it('groupRows draws the board computer from its summary until its board is in, and one connecting group before any overview', () => {
    const here = sum(HERE, 'local', { projects: [{ name: 'p', needs_you: 0, working: 1, blocked: 0 }] })
    const sel = { computer: HERE, project: null, ticket: null }
    expect(groupRows([here], board([], [], { loaded: false }), sel, now)[0].rows.map((r) => r.name)).toEqual(['p'])
    expect(groupRows([here], board([proj('q')], [], { off: true }), sel, now)[0].rows.map((r) => r.name)).toEqual(['p'])
    const first = groupRows([], board([], []), sel, now)
    expect(first.map((x) => [x.name, x.note])).toEqual([[HERE, 'connecting…']])
  })

  it('walkGroups walks into the next computer', () => {
    const mini = sum('mini', 'connected', {
      projects: [{ name: 'api', needs_you: 0, working: 1, blocked: 0 }],
      agents: [{ ticket: 'api/T-1', project: 'api', title: 't', status: 'working', since: '', has_session: true }],
    })
    const box = sum('box', 'off')
    const sel = { computer: HERE, project: 'a', ticket: null }
    const groups = groupRows([sum(HERE, 'local'), mini, box], board([proj('a')], []), sel, now)
    const rows = walkGroups(groups)
    expect(rows.map(rowKey)).toEqual([`${HERE}|a`, 'mini|api', 'mini|@api/T-1'])
    expect(stepLeft(rows, sel, true)).toEqual({ computer: 'mini', project: 'api' })
    expect(stepLeft(rows, { computer: 'mini', project: 'api', ticket: 'api/T-1' }, false)).toEqual({ computer: 'mini', project: 'api' })
  })
})

describe('the left part has no rows the terminal app lacks', () => {
  it('no computers section, no + add computer button, no all row, no N new project row', () => {
    expect(app).not.toContain('<Computers')
    for (const src of [app, list]) {
      expect(src).not.toContain('+ add computer')
      expect(src).not.toMatch(/<kbd>N<\/kbd>\s*new project/)
      expect(src).not.toContain('class="all"')
    }
    expect(list).not.toContain('onnew')
    expect(Object.keys(import.meta.glob('./Computers.svelte'))).toEqual([])
  })
})

describe('which computer holds the selected project', () => {
  const mini = sum('mini', 'connected', { projects: [{ name: 'api', needs_you: 0, working: 0, blocked: 0, context: 'work' }] })
  const here = sum(HERE, 'local', { projects: [{ name: 'a', needs_you: 0, working: 0, blocked: 0 }] })
  it('marks only the header of the selected project\'s computer, and follows the selection', () => {
    const b = board([proj('a', { context: 'personal' } as Partial<ProjectEntry>)], [])
    const holds = (computer: string, project: string | null) =>
      groupRows([here, mini], b, { computer, project, ticket: null }).map((g) => g.holds)
    expect(holds(HERE, 'a')).toEqual([true, false])
    expect(holds('mini', 'api')).toEqual([false, true])
    expect(holds('mini', null)).toEqual([false, false])
    expect(list).toContain('class:holds={g.holds}')
    expect(list).toContain("g.holds ? '▸' : ''")
  })
  it('shows every project\'s context, from the board entry or the summary', () => {
    const b = board([proj('a', { context: 'personal' } as Partial<ProjectEntry>)], [])
    const g = groupRows([here, mini], b, { computer: HERE, project: null, ticket: null })
    expect(g[0].rows[0].context).toBe('personal')
    expect(g[1].rows[0].context).toBe('work')
    expect(list).toContain('contextColor(r.context)')
  })
  it('titles the board with the computer (`this` for this one) and the project', () => {
    expect(boardTitleParts(HERE, 'a')).toEqual({ computer: 'this', project: 'a' })
    expect(boardTitleParts('mini', 'api')).toEqual({ computer: 'mini', project: 'api' })
    expect(boardTitleParts('mini', null)).toBeNull()
    expect(app).toContain('subTail={boardTitleParts(shown, projectFilter)?.project}')
  })
})
