import { describe, expect, it } from 'vitest'
import {
  contextOf,
  countsLine,
  existingProjectBody,
  filterByProject,
  newProjectBody,
  projectMarks,
  unknownProject,
} from './projects'
import type { ProjectEntry, StatusCounts, TicketEntry } from './types'

const zero: StatusCounts = { backlog: 0, queued: 0, working: 0, needs_you: 0, in_review: 0, blocked: 0, done: 0 }

function t(id: string, project: string | null): TicketEntry {
  return {
    kind: 'ok',
    problems: [],
    ticket: {
      id, title: id, project, tags: [], priority: 'normal', status: 'backlog',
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
  it('contextOf gives the context of the named project', () => {
    const p = (name: string, context: ProjectEntry['context']): ProjectEntry => ({
      name, context, repo_url: null, description: null, counts: zero,
    })
    const list = [p('a', 'work'), p('b', null)]
    expect(contextOf(list, 'a')).toBe('work')
    expect(contextOf(list, 'b')).toBeNull()
    expect(contextOf(list, 'A')).toBeNull()
    expect(contextOf(list, null)).toBeNull()
  })
  it('unknownProject refuses a name no project has, ignoring case', () => {
    const names = ['web', 'Api']
    expect(unknownProject('web', names)).toBeNull()
    expect(unknownProject(' API ', names)).toBeNull()
    expect(unknownProject('nope', names)).toBe('no project named "nope"; add it first')
    // Nothing typed yet, or no list to check against: the server decides.
    expect(unknownProject('  ', names)).toBeNull()
    expect(unknownProject('nope', [])).toBeNull()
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

describe('projectMarks', () => {
  it('lists needs you, working and blocked, leaving zeros out', () => {
    expect(projectMarks({ ...zero, needs_you: 1, blocked: 1 })).toEqual([
      { glyph: '◉', n: 1, tone: 'needs' },
      { glyph: '✕', n: 1, tone: 'fail' },
    ])
    expect(projectMarks(zero)).toEqual([])
  })
})
