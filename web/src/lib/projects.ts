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

/** The context of project `name` (the one its tickets run in), when it is listed with one. */
export function contextOf(list: ProjectEntry[], name: string | null): Context | null {
  return list.find((p) => p.name === name)?.context ?? null
}

/**
 * Why `name` cannot be a ticket's project, as the server says it: a ticket must name a
 * registered project (compared without regard to case). `null` when it can, or when the
 * list is unknown (empty): the server decides then.
 */
export function unknownProject(name: string, names: string[]): string | null {
  const n = name.trim()
  if (n === '' || names.length === 0) return null
  if (names.some((p) => p.toLowerCase() === n.toLowerCase())) return null
  return `no project named "${n}"; add it first`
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

export interface ProjectMark {
  glyph: '◉' | '●' | '✕'
  n: number
  tone: 'needs' | 'work' | 'fail'
}

/** The marks after a project's name in the rail: needs you, working, blocked; zero counts left out. */
export function projectMarks(c: StatusCounts): ProjectMark[] {
  const all: ProjectMark[] = [
    { glyph: '◉', n: c.needs_you, tone: 'needs' },
    { glyph: '●', n: c.working, tone: 'work' },
    { glyph: '✕', n: c.blocked, tone: 'fail' },
  ]
  return all.filter((m) => m.n > 0)
}
