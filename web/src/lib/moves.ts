// Which moves of a card are offered. Ported from src/tui/actions/moves.rs and run_move in
// src/tui/actions.rs. The server decides in the end; these are the moves worth asking.
import { STATUSES } from './board'
import type { Status, Ticket } from './types'

export type Side = 'left' | 'right'

/** The terminal app's lanes (Rust `lane_of`). */
export const TUI_LANE: Record<Status, number> = {
  needs_you: 0,
  blocked: 0,
  working: 1,
  queued: 2,
  in_review: 3,
  backlog: 4,
  done: 5,
}

/** The web board's columns: one per status, in `STATUSES` order. */
export const WEB_LANE = Object.fromEntries(STATUSES.map((s, i) => [s, i])) as Record<Status, number>

/** Why a card cannot be moved by hand at all. */
export function fixedReason(s: Status): string | null {
  if (s === 'working') return 'working belongs to the runner; it cannot be moved'
  if (s === 'needs_you') return 'answer the question first; a ticket that needs you cannot be moved'
  return null
}

/** The statuses a card may be moved to. A backlog or done ticket with a PR may go back to review. */
export function targets(from: Status, hasPr: boolean): Status[] {
  let v: Status[]
  switch (from) {
    case 'working':
    case 'needs_you':
      v = []
      break
    case 'blocked':
      v = ['backlog', 'queued']
      break
    case 'in_review':
      v = ['done', 'backlog']
      break
    case 'backlog':
      v = ['queued', 'done']
      break
    case 'queued':
      v = ['backlog', 'done']
      break
    case 'done':
      v = ['backlog', 'queued']
      break
  }
  if (hasPr && (from === 'backlog' || from === 'done')) v.push('in_review')
  return v
}

/** `H`/`L`: the nearest offered lane on that side, or why there is none. */
export function stepTarget(
  from: Status,
  side: Side,
  hasPr: boolean,
  lane: Record<Status, number> = WEB_LANE,
): { ok: Status } | { err: string } {
  const reason = fixedReason(from)
  if (reason) return { err: reason }
  const here = lane[from]
  const c = targets(from, hasPr).sort((a, b) => lane[a] - lane[b])
  const found =
    side === 'left' ? [...c].reverse().find((s) => lane[s] < here) : c.find((s) => lane[s] > here)
  return found ? { ok: found } : { err: 'nowhere to move it that way' }
}

/** A drop on the column of `onto`: the status to take, or null when nothing should happen. */
export function dropTarget(from: Status, onto: Status, hasPr: boolean): Status | null {
  return targets(from, hasPr).includes(onto) ? onto : null
}

export type MoveCall = { kind: 'queue' } | { kind: 'unqueue' } | { kind: 'status'; status: Status }

/** The routes to call for a move (Rust `run_move`). */
export function moveCalls(from: Status, to: Status): MoveCall[] {
  if (to === 'queued') return [{ kind: 'queue' }]
  if (from === 'queued' && to === 'done') return [{ kind: 'unqueue' }, { kind: 'status', status: 'done' }]
  if (from === 'queued') return [{ kind: 'unqueue' }]
  return [{ kind: 'status', status: to }]
}

/** The `Q` guard. */
export function queueCheck(t: Ticket): { ok: true } | { err: string } {
  if (t.status === 'queued') return { err: 'already queued' }
  if (targets(t.status, !!t.pr_url).includes('queued')) return { ok: true }
  return { err: fixedReason(t.status) ?? 'it cannot be queued from here' }
}

/** The `u` guard. */
export function unqueueCheck(t: Ticket): { ok: true } | { err: string } {
  if (t.status === 'queued') return { ok: true }
  return { err: fixedReason(t.status) ?? 'not queued' }
}
