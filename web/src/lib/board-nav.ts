import { laneCards } from './board'
import type { Status, Ticket } from './types'

/** The parts of the page focus moves between (the terminal app's Left, Board, Live, Details). */
export type Part = 'projects' | 'board' | 'agents' | 'drawer'
export type Dir = 'left' | 'right' | 'up' | 'down'

type Groups = Record<Status, Ticket[]>

/** The first card of the first non-empty lane. */
export function firstCard(groups: Groups): string | null {
  for (const l of laneCards(groups)) if (l.length > 0) return l[0].id
  return null
}

function locate(groups: Groups, id: string | null): { col: number; row: number } | null {
  if (id === null) return null
  const lanes = laneCards(groups)
  for (let col = 0; col < lanes.length; col++) {
    const row = lanes[col].findIndex((t) => t.id === id)
    if (row >= 0) return { col, row }
  }
  return null
}

/** j/k: the card below or above in its column, clamped. */
export function stepCard(groups: Groups, cursor: string | null, down: boolean): string | null {
  const at = locate(groups, cursor)
  if (!at) return firstCard(groups)
  const col = laneCards(groups)[at.col]
  const row = down ? Math.min(at.row + 1, col.length - 1) : Math.max(at.row - 1, 0)
  return col[row].id
}

/** h/l: the nearest non-empty column on that side, at the same row when it can. */
export function stepLane(
  groups: Groups,
  cursor: string | null,
  side: 'left' | 'right',
): string | null {
  const at = locate(groups, cursor)
  if (!at) return firstCard(groups)
  const step = side === 'left' ? -1 : 1
  const lanes = laneCards(groups)
  for (let c = at.col + step; c >= 0 && c < lanes.length; c += step) {
    const col = lanes[c]
    if (col.length > 0) return col[Math.min(at.row, col.length - 1)].id
  }
  return cursor
}

/** J/K: the next or previous project, wrapping. */
export function stepProject(names: string[], current: string | null, down: boolean): string | null {
  const n = names.length
  if (n === 0) return null
  const i = current === null ? -1 : names.indexOf(current)
  if (i < 0) return down ? names[0] : names[n - 1]
  return names[down ? (i + 1) % n : (i + n - 1) % n]
}

/** j/k on the project list, whose first row is "All" (null). Clamps. */
export function stepProjectRow(
  names: string[],
  current: string | null,
  down: boolean,
): string | null {
  const i = current === null ? 0 : names.indexOf(current) + 1
  const next = Math.max(0, Math.min(names.length, i + (down ? 1 : -1)))
  return next === 0 ? null : names[next - 1]
}

/** The ticket the keys act on, by focused part. */
export function keyedTicket(
  focus: Part,
  cursor: string | null,
  drawer: string | null,
  agentSel: string | null,
): string | null {
  if (focus === 'agents') return agentSel ?? cursor
  if (focus === 'drawer') return drawer ?? cursor
  return cursor ?? drawer
}

/** Selecting a ticket makes the board follow: no filter stays none, else the ticket's project. */
export function filterAfterSelect(filter: string | null, ticketProject: string | null): string | null {
  return filter === null ? null : (ticketProject ?? filter)
}

/**
 * ctrl-h/j/k/l: the visible part in that direction, or null. The parts sit as projects,
 * middle (board over agents), details; a hidden part is stepped over, and going into the
 * middle lands on the board, or on the agents part when the board is hidden.
 */
export function focusPart(
  focus: Part,
  dir: Dir,
  visible: { projects?: boolean; board?: boolean; agents: boolean; drawer: boolean },
): Part | null {
  const on: Record<Part, boolean> = { projects: visible.projects ?? true, board: visible.board ?? true, agents: visible.agents, drawer: visible.drawer }
  const first = (...ps: Part[]) => ps.find((p) => on[p]) ?? null
  const inMiddle = focus === 'board' || focus === 'agents'
  if (dir === 'left') return inMiddle ? first('projects') : focus === 'drawer' ? first('board', 'agents', 'projects') : null
  if (dir === 'right') return inMiddle ? first('drawer') : focus === 'projects' ? first('board', 'agents', 'drawer') : null
  if (dir === 'down') return focus === 'board' ? first('agents') : null
  return focus === 'agents' ? first('board') : null
}

/** What a project change does to the selection: a project row clears it, J/K takes the first card. */
export function cursorAfterProject(
  groups: Groups,
  by: 'row' | 'step',
): { cursor: string | null; clearAgent: boolean } {
  return by === 'row'
    ? { cursor: null, clearAgent: true }
    : { cursor: firstCard(groups), clearAgent: false }
}

/** Who answers Escape: the page ('app') or the topmost box that owns it ('other': a dialog, the drawer). */
export function escapeLayer(s: { overlay: string | null; drawer: boolean; dialog: boolean }): 'app' | 'other' {
  if (s.dialog) return s.overlay !== null && s.overlay !== 'playbook' ? 'app' : 'other'
  if (s.drawer && (s.overlay === null || s.overlay === 'playbook')) return 'other'
  return 'app'
}
