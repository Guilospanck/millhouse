/** `/api/tickets/<project>/<number>` for a full ticket name `<project>/T-<n>`. */
export function ticketPath(id: string): string {
  const i = id.indexOf('/')
  if (i < 0) throw new Error('give the project too: <project>/' + id)
  return `/api/tickets/${encodeURIComponent(id.slice(0, i))}/${encodeURIComponent(id.slice(i + 1))}`
}

/** A backlog ticket that moved to another project: its old and new full names. */
export interface TicketMove {
  from: string
  to: string
}

/** The move in a `changed` event's data, or null for plain `changed`. */
export function parseMove(data: string): TicketMove | null {
  try {
    const v = JSON.parse(data)
    if (v && typeof v.from === 'string' && typeof v.to === 'string') return { from: v.from, to: v.to }
  } catch {
    // plain `changed`
  }
  return null
}

/** The selection after a move: the new name when the moved ticket was selected. */
export function followMove(selected: string | null, m: TicketMove): string | null {
  return selected === m.from ? m.to : selected
}
