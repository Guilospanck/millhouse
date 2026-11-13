import type { BrokenEntry, Priority, Status, Ticket, TicketEntry } from './types'

export const STATUSES: Status[] = ['backlog', 'queued', 'working', 'in_review', 'blocked', 'done']

export const STATUS_LABELS: Record<Status, string> = {
  backlog: 'Backlog',
  queued: 'Queued',
  working: 'Working',
  in_review: 'In review',
  blocked: 'Blocked',
  done: 'Done',
}

const PRIORITY_RANK: Record<Priority, number> = { urgent: 0, high: 1, normal: 2, low: 3 }

function compare(a: Ticket, b: Ticket): number {
  const byPriority = PRIORITY_RANK[a.priority] - PRIORITY_RANK[b.priority]
  if (byPriority !== 0) return byPriority
  return a.id.localeCompare(b.id, undefined, { numeric: true })
}

/** Tickets per status, each column ordered urgent to low, then by id. Broken entries are left out. */
export function groupByStatus(entries: TicketEntry[]): Record<Status, Ticket[]> {
  const groups = Object.fromEntries(STATUSES.map((s) => [s, [] as Ticket[]])) as Record<
    Status,
    Ticket[]
  >
  for (const e of entries) {
    if (e.kind === 'ok') groups[e.ticket.status]?.push(e.ticket)
  }
  for (const s of STATUSES) groups[s].sort(compare)
  return groups
}

export function brokenEntries(entries: TicketEntry[]): BrokenEntry[] {
  return entries.filter((e): e is BrokenEntry => e.kind === 'broken')
}

/** Comma-separated tag input to a list: trimmed, empties dropped, duplicates removed, order kept. */
export function parseTags(input: string): string[] {
  const out: string[] = []
  for (const part of input.split(',')) {
    const tag = part.trim()
    if (tag && !out.includes(tag)) out.push(tag)
  }
  return out
}

/** Whether leaving a form needs the user's confirmation: only when it holds unsaved changes. */
export function shouldConfirmDiscard(dirty: boolean): boolean {
  return dirty
}

/** True when it is fine to drop the form: nothing unsaved, or the user agreed. */
export function confirmDiscard(
  dirty: boolean,
  ask: (message: string) => boolean = (m) => window.confirm(m),
): boolean {
  return !shouldConfirmDiscard(dirty) || ask('Discard unsaved changes?')
}
