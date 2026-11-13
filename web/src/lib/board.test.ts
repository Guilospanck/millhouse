import { describe, expect, it } from 'vitest'
import { brokenEntries, groupByStatus, parseTags, STATUSES } from './board'
import type { Priority, Status, TicketEntry } from './types'

function ok(id: string, status: Status, priority: Priority): TicketEntry {
  return {
    kind: 'ok',
    problems: [],
    ticket: {
      id,
      title: id,
      project: 'p',
      context: 'work',
      tags: [],
      priority,
      status,
      created_at: '2026-01-01T00:00:00Z',
      attachments: [],
      history: [],
      description: '',
    },
  }
}

describe('board', () => {
  it('groups_by_status_in_priority_order', () => {
    const g = groupByStatus([
      ok('a', 'backlog', 'low'),
      ok('b', 'backlog', 'urgent'),
      ok('c', 'backlog', 'normal'),
      ok('d', 'backlog', 'high'),
      ok('e', 'done', 'normal'),
    ])
    expect(STATUSES).toEqual(['backlog', 'queued', 'working', 'in_review', 'blocked', 'done'])
    expect(g.backlog.map((t) => t.id)).toEqual(['b', 'd', 'c', 'a'])
    expect(g.done.map((t) => t.id)).toEqual(['e'])
    expect(g.queued).toEqual([])
  })

  it('broken_entries_are_separated', () => {
    const entries: TicketEntry[] = [
      ok('a', 'backlog', 'normal'),
      { kind: 'broken', id: 'x', error: 'bad toml' },
    ]
    expect(brokenEntries(entries)).toEqual([{ kind: 'broken', id: 'x', error: 'bad toml' }])
    const g = groupByStatus(entries)
    expect(Object.values(g).flat().map((t) => t.id)).toEqual(['a'])
  })

  it('ties_break_by_id', () => {
    const g = groupByStatus([
      ok('t-3', 'working', 'high'),
      ok('t-1', 'working', 'high'),
      ok('t-2', 'working', 'high'),
    ])
    expect(g.working.map((t) => t.id)).toEqual(['t-1', 't-2', 't-3'])
  })
})

describe('parseTags', () => {
  it('trims, drops empties, dedupes and keeps order', () => {
    expect(parseTags(' b, a ,,b,  c ,a, ')).toEqual(['b', 'a', 'c'])
    expect(parseTags('')).toEqual([])
    expect(parseTags(' , ')).toEqual([])
  })
})
