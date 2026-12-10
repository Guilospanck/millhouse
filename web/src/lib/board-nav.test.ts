import { describe, expect, it } from 'vitest'
import { STATUSES } from './board'
import {
  filterAfterSelect,
  cursorAfterProject,
  escapeLayer,
  firstCard,
  focusPart,
  keyedTicket,
  stepCard,
  stepLane,
  stepProject,
  toggleDetails,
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

  it('focus steps over a hidden part', () => {
    const v = (hidden: string[]) => ({
      projects: !hidden.includes('projects'),
      board: !hidden.includes('board'),
      agents: !hidden.includes('agents'),
      drawer: !hidden.includes('drawer'),
    })
    // No board: the agents part is the middle.
    expect(focusPart('projects', 'right', v(['board']))).toBe('agents')
    expect(focusPart('drawer', 'left', v(['board']))).toBe('agents')
    expect(focusPart('agents', 'up', v(['board']))).toBeNull()
    // No middle at all: the side parts are neighbours.
    expect(focusPart('projects', 'right', v(['board', 'agents']))).toBe('drawer')
    expect(focusPart('drawer', 'left', v(['board', 'agents']))).toBe('projects')
    // No projects part: nothing to the left of the middle.
    expect(focusPart('board', 'left', v(['projects']))).toBeNull()
    expect(focusPart('projects', 'right', v(['board', 'agents', 'drawer']))).toBeNull()
  })

  it('the board follows a selected ticket', () => {
    expect(filterAfterSelect(null, 'p')).toBeNull()
    expect(filterAfterSelect('q', 'p')).toBe('p')
    expect(filterAfterSelect('q', null)).toBe('q')
  })
})

describe('a project change', () => {
  const g = (...ids: string[]) => {
    const out = Object.fromEntries(STATUSES.map((s) => [s, [] as never[]])) as never as Parameters<typeof firstCard>[0]
    ids.forEach((id, i) => out[STATUSES[i]].push({ id } as never))
    return out
  }
  it('a project row clears the cursor and the agent (step_left)', () => {
    expect(cursorAfterProject(g('a', 'b'), 'row')).toEqual({ cursor: null, clearAgent: true })
  })
  it('J/K takes the first card, or none, and keeps the agent (step_project)', () => {
    expect(cursorAfterProject(g('a', 'b'), 'step')).toEqual({ cursor: 'a', clearAgent: false })
    expect(cursorAfterProject(g(), 'step')).toEqual({ cursor: null, clearAgent: false })
  })
})

describe('escape', () => {
  it('closes exactly the top layer', () => {
    const base = { overlay: null, drawer: false, dialog: false }
    expect(escapeLayer(base)).toBe('app')
    expect(escapeLayer({ ...base, dialog: true })).toBe('other')
    expect(escapeLayer({ ...base, drawer: true })).toBe('other')
    expect(escapeLayer({ ...base, overlay: 'jump', drawer: true })).toBe('app')
    expect(escapeLayer({ ...base, overlay: 'playbook' })).toBe('app')
    expect(escapeLayer({ ...base, overlay: 'playbook', drawer: true })).toBe('other')
    expect(escapeLayer({ ...base, overlay: 'playbook', dialog: true })).toBe('other')
    expect(escapeLayer({ ...base, overlay: 'keys', dialog: true })).toBe('app')
  })
})

describe('toggleDetails', () => {
  it('closes an open pane, opens on the cursor, or stays shut without one', () => {
    expect(toggleDetails('a/T-1', 'a/T-2')).toBeNull()
    expect(toggleDetails(null, 'a/T-2')).toBe('a/T-2')
    expect(toggleDetails(null, null)).toBeNull()
  })
})
