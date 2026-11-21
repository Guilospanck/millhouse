import { describe, expect, it } from 'vitest'
import { countsLine, existingProjectBody, filterByProject, newProjectBody, registeredNames } from './projects'
import type { ProjectEntry, StatusCounts, TicketEntry } from './types'

const zero: StatusCounts = { backlog: 0, queued: 0, working: 0, needs_you: 0, in_review: 0, blocked: 0, done: 0 }

function t(id: string, project: string | null): TicketEntry {
  return {
    kind: 'ok',
    problems: [],
    ticket: {
      id, title: id, project, context: 'personal', tags: [], priority: 'normal', status: 'backlog',
      created_at: '2026-01-01T00:00:00Z', attachments: [], history: [], description: '',
    },
  }
}
const broken: TicketEntry = { kind: 'broken', id: 'x', error: 'bad' }

describe('projects', () => {
  it('filterByProject matches the exact name only', () => {
    const entries = [t('1', 'foo'), t('2', 'Foo'), t('3', 'bar'), broken]
    expect(filterByProject(entries, 'foo')).toEqual([entries[0]])
    expect(filterByProject(entries, null)).toEqual(entries)
  })
  it('countsLine lists non-zero statuses in board order', () => {
    expect(countsLine({ ...zero, queued: 1, blocked: 2 })).toBe('Queued 1, Blocked 2')
    expect(countsLine(zero)).toBe('')
  })
  it('registeredNames skips unregistered entries', () => {
    const p = (name: string, registered: boolean): ProjectEntry => ({
      name, registered, context: null, repo_url: null, description: null, counts: zero,
    })
    expect(registeredNames([p('a', true), p('b', false), p('c', true)])).toEqual(['a', 'c'])
  })
  it('newProjectBody sets visibility public only when checked', () => {
    const f = { name: ' a ', context: 'work' as const, description: 'd', isPublic: false }
    expect(newProjectBody(f)).toEqual({ name: 'a', context: 'work', description: 'd' })
    expect(newProjectBody({ ...f, isPublic: true }).visibility).toBe('public')
  })
  it('existingProjectBody leaves blank repo_url and description out', () => {
    const f = { name: 'a', context: 'work' as const, repoUrl: '  ', description: '' }
    expect(existingProjectBody(f)).toEqual({ name: 'a', context: 'work' })
    expect(existingProjectBody({ ...f, repoUrl: ' https://x/y ', description: ' d ' })).toEqual({
      name: 'a', context: 'work', repo_url: 'https://x/y', description: ' d ',
    })
  })
})
