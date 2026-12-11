import { keptSession } from './agents'
import { THIS_MAC } from './computer'
import { stepTarget } from './moves'
import { tokenForProject, tokenForTicket } from './token-box'
import type { ProjectEntry, RunnerStatus, Ticket, TicketEntry } from './types'

export type Section = { kind: 'ticket'; id: string } | { kind: 'project' } | { kind: 'goto' } | { kind: 'millhouse' }

export function sectionName(s: Section): string {
  switch (s.kind) {
    case 'ticket':
      return `Ticket ${s.id}`
    case 'project':
      return 'Project'
    case 'goto':
      return 'Go to'
    case 'millhouse':
      return 'Millhouse'
  }
}

const rank = (s: Section) => ({ ticket: 1, project: 2, goto: 3, millhouse: 4 })[s.kind]

export type JumpAct =
  | 'NewTicket'
  | 'NewProject'
  | 'Open'
  | 'Edit'
  | 'EditPlaybook'
  | 'Queue'
  | 'Unqueue'
  | 'MoveLeft'
  | 'MoveRight'
  | 'OpenPr'
  | 'NextNeedsYou'
  | 'EnterSession'
  | 'HandBack'
  | 'AskBefore'
  | 'TokenDialog'
  | 'ProjectToken'
  | 'RefreshAgents'
  | 'Search'
  | 'Keys'
  | 'Unzoom'
  | 'LayoutReset'
  | 'AddComputer'

export interface JumpCtx {
  tickets: Ticket[]
  projects: ProjectEntry[]
  project: string | null
  keyed: Ticket | null
  agentSel: string | null
  runner: RunnerStatus | null
  /** The page's layout: a part is zoomed; something differs from the default view. */
  zoomed?: boolean
  layoutChanged?: boolean
  /** The computers of the list (this Mac first) and the one shown (null: this Mac). */
  computers?: string[]
  computer?: string | null
}

export function commands(ctx: JumpCtx): { section: Section; name: string; act: JumpAct }[] {
  const v: { section: Section; name: string; act: JumpAct }[] = []
  const add = (section: Section, name: string, act: JumpAct) => v.push({ section, name, act })
  const project: Section = { kind: 'project' }
  add(project, 'new ticket', 'NewTicket')
  add(project, 'new project', 'NewProject')
  if (ctx.project) {
    add(project, 'edit playbook', 'EditPlaybook')
    if (tokenForProject(ctx.projects.find((p) => p.name === ctx.project))) {
      add(project, `github token for ${ctx.project}`, 'ProjectToken')
    }
  }
  const t = ctx.keyed
  if (t) {
    const id = t.id
    const sec: Section = { kind: 'ticket', id }
    add(sec, `open ${id}`, 'Open')
    add(sec, `edit ${id}`, 'Edit')
    if (t.status === 'backlog' || t.status === 'blocked') add(sec, `queue ${id}`, 'Queue')
    if (t.status === 'queued') add(sec, `unqueue ${id}`, 'Unqueue')
    const hasPr = !!t.pr_url
    for (const [side, act] of [
      ['left', 'MoveLeft'],
      ['right', 'MoveRight'],
    ] as const) {
      const r = stepTarget(t.status, side, hasPr)
      if ('ok' in r) add(sec, `move ${id} to ${r.ok.replace(/_/g, ' ')}`, act)
    }
    if (hasPr) add(sec, `open the pull request of ${id}`, 'OpenPr')
    if (tokenForTicket(t, ctx.projects)) add(sec, `github token for ${id}`, 'TokenDialog')
    if (t.status === 'working' || t.status === 'needs_you') {
      add(sec, `hand ${id} back to millhouse`, 'HandBack')
      const held = ctx.runner?.tickets?.find((e) => e.id === id)?.held === true
      add(sec, `ask before each step ${held ? 'off' : 'on'} (${id})`, 'AskBefore')
    }
  }
  if (ctx.agentSel && keptSession(ctx.runner, ctx.agentSel)) {
    add({ kind: 'ticket', id: ctx.agentSel }, `go into ${ctx.agentSel}'s session`, 'EnterSession')
  }
  if (ctx.tickets.some((x) => x.status === 'needs_you')) {
    add({ kind: 'goto' }, 'next ticket that needs you', 'NextNeedsYou')
  }
  if (ctx.project || t?.project) add(project, 'refresh the claude setup in the sandboxes', 'RefreshAgents')
  add({ kind: 'goto' }, 'search', 'Search')
  if (ctx.zoomed) add({ kind: 'millhouse' }, 'unzoom', 'Unzoom')
  if (ctx.layoutChanged) add({ kind: 'millhouse' }, 'reset view to default', 'LayoutReset')
  add({ kind: 'millhouse' }, 'keys', 'Keys')
  add({ kind: 'millhouse' }, 'add computer', 'AddComputer')
  return v
}

export type JumpItem =
  | { kind: 'command'; act: JumpAct }
  | { kind: 'project'; name: string }
  | { kind: 'ticket'; id: string }
  /** Show this computer's board (this Mac: `this Mac`). */
  | { kind: 'computer'; name: string }
  /** Remove this computer from the list (asks first). */
  | { kind: 'removeComputer'; name: string }

/** Every match, grouped by section; every word of the query must be in the line (case ignored). */
export function results(query: string, ctx: JumpCtx): { section: Section; item: JumpItem; line: string }[] {
  const words = query.split(/\s+/).filter(Boolean).map((w) => w.toLowerCase())
  const ok = (line: string) => {
    const l = line.toLowerCase()
    return words.every((w) => l.includes(w))
  }
  const out: { section: Section; item: JumpItem; line: string }[] = []
  for (const c of commands(ctx)) {
    if (ok(`${sectionName(c.section)} ${c.name}`)) out.push({ section: c.section, item: { kind: 'command', act: c.act }, line: c.name })
  }
  const goto: Section = { kind: 'goto' }
  // As in the terminal app: `computer <name>`, every computer, this Mac first.
  for (const n of ctx.computers ?? []) {
    const line = `computer ${n}`
    if (ok(`${sectionName(goto)} ${line}`)) out.push({ section: goto, item: { kind: 'computer', name: n }, line })
  }
  const mh: Section = { kind: 'millhouse' }
  for (const n of (ctx.computers ?? []).filter((n) => n !== THIS_MAC)) {
    const line = `remove computer ${n}`
    if (ok(`${sectionName(mh)} ${line}`)) out.push({ section: mh, item: { kind: 'removeComputer', name: n }, line })
  }
  for (const p of ctx.projects) {
    if (ok(`${sectionName(goto)} ${p.name}`)) out.push({ section: goto, item: { kind: 'project', name: p.name }, line: `project ${p.name}` })
  }
  if (words.length > 0) {
    for (const t of ctx.tickets) {
      if (ok(`${t.id} ${t.title ?? ''} ${t.project ?? ''}`)) {
        out.push({ section: goto, item: { kind: 'ticket', id: t.id }, line: `${t.id}  ${t.title ?? '(no title)'}` })
      }
    }
  }
  return out.sort((a, b) => rank(a.section) - rank(b.section))
}

/** The selection after a key in the jump box, clamped to the list. */
export function jumpSel(sel: number, n: number, key: string, shift: boolean): number {
  if (n === 0) return 0
  let s = sel
  if (key === 'ArrowDown' || (key === 'Tab' && !shift)) s += 1
  else if (key === 'ArrowUp' || (key === 'Tab' && shift)) s -= 1
  else if (key === 'PageDown') s += 12
  else if (key === 'PageUp') s -= 12
  else if (key === 'Home') s = 0
  else if (key === 'End') s = n - 1
  return Math.min(Math.max(s, 0), n - 1)
}

/** `matches_search`: empty matches all; else the id or title contains the query, case ignored. */
export function matchesSearch(t: Ticket, q: string): boolean {
  if (q === '') return true
  const n = q.toLowerCase()
  return t.id.toLowerCase().includes(n) || (t.title ?? '').toLowerCase().includes(n)
}

/** The entries the search lets through: all when empty, else only the tickets that match. */
export function filterBySearch(entries: TicketEntry[], q: string): TicketEntry[] {
  if (q === '') return entries
  return entries.filter((e) => e.kind === 'ok' && matchesSearch(e.ticket, q))
}
