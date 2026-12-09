import { describe, expect, it } from 'vitest'
import { STATUSES } from './board'
import {
  filterAfterSelect,
  firstCard,
  focusPart,
  keyedTicket,
  stepCard,
  stepLane,
  stepProject,
  stepProjectRow,
} from './board-nav'
import type { Status, Ticket } from './types'

function groups(cols: Partial<Record<Status, string[]>>): Record<Status, Ticket[]> {
  return Object.fromEntries(
    STATUSES.map((s) => [s, (cols[s] ?? []).map((id) => ({ id }) as Ticket)]),
  ) as Record<Status, Ticket[]>
}

describe('board-nav', () => {
  it('j and k stay in the column and clamp', () => {
    const g = groups({ queued: ['A', 'B'] })
    expect(stepCard(g, 'A', true)).toBe('B')
    expect(stepCard(g, 'B', true)).toBe('B')
    expect(stepCard(g, 'A', false)).toBe('A')
    expect(stepCard(g, null, true)).toBe(firstCard(g))
    expect(firstCard(g)).toBe('A')
  })

  it('h and l skip empty columns and keep the row', () => {
    const g = groups({ backlog: ['A', 'B'], working: ['C'] })
    expect(stepLane(g, 'B', 'right')).toBe('C')
    expect(stepLane(g, 'C', 'left')).toBe('A')
    expect(stepLane(g, 'A', 'left')).toBe('A')
    expect(stepLane(g, null, 'right')).toBe('A')
  })

  it('J and K wrap over projects', () => {
    const names = ['a', 'b']
    expect(stepProject(names, 'b', true)).toBe('a')
    expect(stepProject(names, 'a', false)).toBe('b')
    expect(stepProject(names, null, true)).toBe('a')
    expect(stepProject(names, null, false)).toBe('b')
    expect(stepProject([], null, true)).toBeNull()
  })

  it('j and k on the project list include All', () => {
    expect(stepProjectRow(['a', 'b'], null, true)).toBe('a')
    expect(stepProjectRow(['a', 'b'], 'a', false)).toBeNull()
    expect(stepProjectRow(['a', 'b'], 'b', true)).toBe('b')
  })

  it("the keys act on the focused part's ticket", () => {
    expect(keyedTicket('agents', 'c', 'd', 'x')).toBe('x')
    expect(keyedTicket('agents', 'c', 'd', null)).toBe('c')
    expect(keyedTicket('drawer', 'c', 'd', 'x')).toBe('d')
    expect(keyedTicket('board', 'c', 'd', 'x')).toBe('c')
    expect(keyedTicket('board', null, 'd', null)).toBe('d')
  })

  it('focus moves like the terminal app', () => {
    const all = { agents: true, drawer: true }
    expect(focusPart('board', 'left', all)).toBe('projects')
    expect(focusPart('drawer', 'left', all)).toBe('board')
    expect(focusPart('projects', 'right', all)).toBe('board')
    expect(focusPart('board', 'right', all)).toBe('drawer')
    expect(focusPart('agents', 'right', all)).toBe('drawer')
    expect(focusPart('board', 'down', all)).toBe('agents')
    expect(focusPart('agents', 'up', all)).toBe('board')
    expect(focusPart('projects', 'up', all)).toBeNull()
    expect(focusPart('board', 'right', { agents: true, drawer: false })).toBeNull()
    expect(focusPart('board', 'down', { agents: false, drawer: true })).toBeNull()
  })

  it('the board follows a selected ticket', () => {
    expect(filterAfterSelect(null, 'p')).toBeNull()
    expect(filterAfterSelect('q', 'p')).toBe('p')
    expect(filterAfterSelect('q', null)).toBe('q')
  })
})
