import type { Context, ContextsInfo, ExistingProject, NewProject, ProjectEntry, StatusCounts, Summary, TicketEntry } from './types'

/** Entries of one project (exact name); with no name, all of them, broken ones included. */
export function filterByProject(entries: TicketEntry[], name: string | null): TicketEntry[] {
  if (name === null) return entries
  return entries.filter((e) => e.kind === 'ok' && e.ticket.project === name)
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

/** The project a new ticket starts on: the one the board shows, else the only one there is (as the terminal app's form). */
export function defaultProject(names: string[], filter: string | null): string {
  if (filter) return filter
  return names.length === 1 ? names[0] : ''
}

export function newProjectBody(f: {
  name: string
  context: Context
  description: string
  isPublic: boolean
  toolchains?: string[]
}): NewProject {
  const body: NewProject = { name: f.name.trim(), context: f.context, description: f.description }
  if (f.isPublic) body.visibility = 'public'
  if (f.toolchains && f.toolchains.length > 0) body.toolchains = f.toolchains
  return body
}

export function existingProjectBody(f: {
  name: string
  context: Context
  repoUrl: string
  description: string
  toolchains?: string[]
}): ExistingProject {
  const body: ExistingProject = { name: f.name.trim(), context: f.context }
  const url = f.repoUrl.trim()
  if (url) body.repo_url = url
  if (f.description.trim()) body.description = f.description
  if (f.toolchains && f.toolchains.length > 0) body.toolchains = f.toolchains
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

/** What the toolchains line says while none is picked: a new repository, an existing one (the terminal app's `TOOLCHAINS_NONE_*`). */
export const TOOLCHAINS_NONE_NEW = 'none yet; a run finds them in the files'
export const TOOLCHAINS_NONE_EXISTING = 'detected from the repository'

/** The toolchains line: the picks, or what happens with none. */
export function toolchainsText(picked: string[], existing: boolean): string {
  if (picked.length > 0) return picked.join(', ')
  return existing ? TOOLCHAINS_NONE_EXISTING : TOOLCHAINS_NONE_NEW
}

/** `picked` with `id` toggled, in catalog order. */
export function togglePick(picked: string[], id: string, all: readonly string[]): string[] {
  const on = new Set(picked)
  if (on.has(id)) on.delete(id)
  else on.add(id)
  return all.filter((x) => on.has(x))
}

/** Shown instead of the visibility field while a repository is given (the terminal app's `VISIBILITY_NOTE`). */
export const VISIBILITY_NOTE = 'visibility applies only to a new repository'

/** The grey line under the clone URL of a context the config lacks (as the terminal app's `template_help`). */
export function templateHelp(context: string, configPath: string): string {
  return `${context} is not in this computer's config: saving adds [contexts.${context}] to ${configPath}`
}

/** Whether the picked context is one this computer's config does not have, so the form asks for a clone URL. */
export function needsTemplate(info: ContextsInfo | null, context: Context): boolean {
  return info !== null && !info.contexts.includes(context)
}

/** Why `t` cannot be a context's `repo_url_template` (the server's checks, as `check_new_context`); `null` when it can. */
export function templateError(t: string): string | null {
  const v = t.trim()
  if (v === '') return 'repo_url_template is empty'
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(v)) return 'repo_url_template has a control character'
  if (v.includes('<owner>')) return 'repo_url_template still has <owner>: put the GitHub owner there'
  if (v.split('{project}').length !== 2) return 'repo_url_template needs {project} once, where the project name goes'
  if (!/^(https?:\/\/|ssh:\/\/|git@)/.test(v)) return 'repo_url_template is a clone URL: https://..., ssh://... or git@host:...'
  return null
}

/**
 * The computers a project can be made on now, in the overview's order (as the terminal app's
 * `reachable_computers`): this computer, those linked and those that would link on use. One
 * that is off, connecting or has no server running is not offered. This computer is always
 * there, first.
 */
export function reachableComputers(overview: Summary[], here: string): string[] {
  const names = overview.filter((s) => s.state === 'local' || s.state === 'connected' || s.state === 'idle').map((s) => s.name)
  return names.includes(here) ? names : [here, ...names]
}

/** The computer the form starts on: the one shown when it is offered, else this one. */
export function defaultComputer(offered: string[], shown: string, here: string): string {
  return offered.includes(shown) ? shown : here
}
