import { STATUS_LABELS, STATUSES } from './board'
import type { Context, ExistingProject, NewProject, ProjectEntry, StatusCounts, TicketEntry } from './types'

/** Entries of one project (exact name); with no name, all of them, broken ones included. */
export function filterByProject(entries: TicketEntry[], name: string | null): TicketEntry[] {
  if (name === null) return entries
  return entries.filter((e) => e.kind === 'ok' && e.ticket.project === name)
}

/** Non-zero counts in board order, e.g. `Queued 1, Blocked 2`. */
export function countsLine(c: StatusCounts): string {
  return STATUSES.filter((s) => c[s] > 0)
    .map((s) => `${STATUS_LABELS[s]} ${c[s]}`)
    .join(', ')
}

export function registeredNames(list: ProjectEntry[]): string[] {
  return list.filter((p) => p.registered).map((p) => p.name)
}

export function newProjectBody(f: {
  name: string
  context: Context
  description: string
  isPublic: boolean
}): NewProject {
  const body: NewProject = { name: f.name.trim(), context: f.context, description: f.description }
  if (f.isPublic) body.visibility = 'public'
  return body
}

export function existingProjectBody(f: {
  name: string
  context: Context
  repoUrl: string
  description: string
}): ExistingProject {
  const body: ExistingProject = { name: f.name.trim(), context: f.context }
  const url = f.repoUrl.trim()
  if (url) body.repo_url = url
  if (f.description.trim()) body.description = f.description
  return body
}
