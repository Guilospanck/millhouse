// The next ticket that needs the owner. Ported from App::asking and next_needs_you in
// src/tui/state.rs; the flash text is the one the terminal app shows (src/tui/actions.rs).
import { isOff } from './left'
import type { Summary, Ticket } from './types'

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

/**
 * The next agent that needs an answer on any computer that is on, after the cursor, oldest
 * question first, cycling (`next_needs_you_anywhere`); the first when the cursor is not listed.
 * Ties keep the overview's order.
 */
export function nextNeedsYouAnywhere(
  overview: Summary[],
  cursor: { computer: string; ticket: string } | null,
): { computer: string; ticket: string } | null {
  const v = overview
    .flatMap((s, n) =>
      s.state === 'local' || s.state === 'connected'
        ? s.agents.filter((a) => a.status === 'needs_you').map((a) => ({ at: Date.parse(a.since) || 0, n, computer: s.name, ticket: a.ticket }))
        : [],
    )
    .sort((a, b) => a.at - b.at || a.n - b.n)
  if (v.length === 0) return null
  const i = cursor === null ? -1 : v.findIndex((x) => x.computer === cursor.computer && x.ticket === cursor.ticket)
  const r = v[(i + 1) % v.length]
  return { computer: r.computer, ticket: r.ticket }
}
