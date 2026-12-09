// The next ticket that needs the owner. Ported from App::asking and next_needs_you in
// src/tui/state.rs; the flash text is the one the terminal app shows (src/tui/actions.rs).
import type { Ticket } from './types'

/** The flash the terminal app shows when no ticket needs the owner (`src/tui/actions.rs`). */
export const NOTHING_NEEDS_YOU = 'nothing needs you'

/** Tickets waiting for an answer, oldest question first, across projects. Blocked tickets wait too. */
export function asking(tickets: Ticket[]): Ticket[] {
  return tickets
    .filter((t) => t.status === 'needs_you' || t.status === 'blocked')
    .map((t) => ({ t, at: Date.parse(t.question?.asked_at ?? t.created_at) || Infinity }))
    .sort((a, b) => (a.at === b.at ? 0 : a.at < b.at ? -1 : 1) || (a.t.id < b.t.id ? -1 : a.t.id > b.t.id ? 1 : 0))
    .map((x) => x.t)
}

/** The ticket that needs an answer after the cursor, cycling; the first when the cursor is not listed. */
export function nextNeedsYou(tickets: Ticket[], cursor: string | null): string | null {
  const v = asking(tickets)
  if (v.length === 0) return null
  const i = cursor === null ? -1 : v.findIndex((t) => t.id === cursor)
  return v[(i + 1) % v.length].id
}
