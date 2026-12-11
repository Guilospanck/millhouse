import { describe, expect, it } from 'vitest'
import app from '../App.svelte?raw'
import list from './ProjectList.svelte?raw'
import { computerHead, leftRows, projectHint, rowKey, stepLeft, walkRows } from './left'
import type { ComputerEntry, ProjectEntry, RunnerStatus, Status, Ticket } from './types'

const proj = (name: string, over: Partial<ProjectEntry> = {}) =>
  ({ name, counts: { needs_you: 0, working: 0, blocked: 0 }, ...over }) as unknown as ProjectEntry
const t = (id: string, project: string, status: Status, over: Partial<Ticket> = {}) =>
  ({ id, project, status, title: id, created_at: '2026-01-01T00:00:00Z', priority: 'normal', ...over }) as Ticket
const runner = (ids: string[]) => ({ tickets: ids.map((id) => ({ id })) }) as unknown as RunnerStatus
const none = { project: null, ticket: null }

describe('the left part, as the terminal app draws it', () => {
  it('names the computer shown in its first row, with local, ssh or off', () => {
    const now = Date.parse('2026-12-11T12:00:00Z')
    const list: ComputerEntry[] = [
      { name: 'this Mac', local: true, seen: '2026-12-11T11:59:30Z' },
      { name: 'studio', local: false, ssh: 'me@studio', state: 'idle' },
      { name: 'mini', local: false, ssh: 'me@mini', state: 'error' },
    ]
    expect(computerHead(list, 'this Mac', now)).toEqual({ name: 'this Mac', on: true, note: 'local' })
    expect(computerHead(list, 'studio', now)).toEqual({ name: 'studio', on: true, note: 'ssh' })
    expect(computerHead(list, 'mini', now)).toEqual({ name: 'mini', on: false, note: 'off' })
    const old = [{ name: 'this Mac', local: true, seen: '2026-12-11T11:50:00Z' }]
    expect(computerHead(old, 'this Mac', now).note).toBe('off')
  })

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
    const rows = walkRows(leftRows([proj('a'), proj('b')], [t('a/1', 'a', 'working')], null, none))
    expect(rows.map(rowKey)).toEqual(['a', '@a/1', 'b'])
    expect(stepLeft(rows, none, true)).toEqual({ project: 'a' })
    expect(stepLeft(rows, none, false)).toEqual({ project: 'b' })
    expect(stepLeft(rows, { project: 'a', ticket: null }, true)).toEqual({ ticket: 'a/1', project: 'a' })
    expect(stepLeft(rows, { project: 'a', ticket: 'a/1' }, true)).toEqual({ project: 'b' })
    expect(stepLeft(rows, { project: 'b', ticket: null }, true)).toEqual({ project: 'b' })
    expect(stepLeft(rows, { project: 'a', ticket: null }, false)).toEqual({ project: 'a' })
    expect(stepLeft([], none, true)).toBeNull()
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
