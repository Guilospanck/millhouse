import { keptSession } from './agents'
import type { Part } from './board-nav'
import { thisComputer } from './computer'
import { stepTarget } from './moves'
import { tokenForProject, tokenForTicket } from './token-box'
import type { ProjectEntry, RunnerStatus, Ticket, TicketEntry } from './types'

export type Section = { kind: 'view' } | { kind: 'ticket'; id: string } | { kind: 'project' } | { kind: 'goto' } | { kind: 'millhouse' }

export function sectionName(s: Section): string {
  switch (s.kind) {
    case 'view':
      return 'View'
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

const rank = (s: Section) => ({ view: 0, ticket: 1, project: 2, goto: 3, millhouse: 4 })[s.kind]

/** The parts as the terminal app's `ALL` lists them, with their jump box names (`part_name`). */
export const VIEW_PARTS: [Part, string][] = [
  ['projects', 'projects'],
  ['board', 'board'],
  ['agents', 'agents'],
  ['drawer', 'details'],
]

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
  | 'OpenRepo'
  | 'NextNeedsYou'
  | 'EnterSession'
  | 'HandBack'
  | 'AskBefore'
  | 'TokenDialog'
  | 'ProjectToken'
  | 'Toolchains'
  | 'Contexts'
  | 'RefreshAgents'
  | 'Search'
  | 'Keys'
  | 'Hide'
  | 'Show'
  | 'Zoom'
  | 'Unzoom'
  | 'LayoutReset'
  | 'AddComputer'
  | 'ClaudeToken'

export interface JumpCtx {
  tickets: Ticket[]
  projects: ProjectEntry[]
  project: string | null
  keyed: Ticket | null
  agentSel: string | null
  runner: RunnerStatus | null
  /**
   * The wide page's layout, for the View commands: the parts on screen, the zoomed one,
   * whether it differs from the default view. Absent on the narrow page, whose parts are fixed.
   */
  view?: { visible: Part[]; zoom: Part | null; changed: boolean }
  /** The computers of the list (this Mac first) and the one shown (null: this Mac). */
  computers?: string[]
  computer?: string | null
  /** The board's computer is off: what acts on its board only says so, so it is not listed. */
  off?: boolean
}

/** The commands that stay while the board is off (the terminal app's `acts_on_board` is false for them). */
const WORKS_OFF: ReadonlySet<JumpAct> = new Set(['NextNeedsYou', 'Keys', 'Hide', 'Show', 'Zoom', 'Unzoom', 'LayoutReset', 'AddComputer'])

export interface JumpCommand {
  section: Section
  name: string
  act: JumpAct
  /** The part a View command acts on. */
  part?: Part
}

export function commands(ctx: JumpCtx): JumpCommand[] {
  const v: JumpCommand[] = []
  const add = (section: Section, name: string, act: JumpAct, part?: Part) => v.push({ section, name, act, ...(part ? { part } : {}) })
  // View, as the terminal app's `commands`: only what changes something.
  if (ctx.view) {
    const view: Section = { kind: 'view' }
    const on = (p: Part) => ctx.view!.visible.includes(p)
    const shown = VIEW_PARTS.filter(([p]) => on(p)).length
    for (const [p, n] of VIEW_PARTS) {
      if (on(p) && shown > 1) add(view, `hide ${n}`, 'Hide', p)
      if (!on(p)) add(view, `show ${n}`, 'Show', p)
    }
    for (const [p, n] of VIEW_PARTS) if (on(p) && ctx.view.zoom !== p) add(view, `zoom ${n}`, 'Zoom', p)
    if (ctx.view.zoom !== null) add(view, 'unzoom', 'Unzoom')
    if (ctx.view.changed) add(view, 'reset view to default', 'LayoutReset')
  }
  const project: Section = { kind: 'project' }
  add(project, 'new ticket', 'NewTicket')
  add(project, 'new project', 'NewProject')
  if (ctx.project) {
    add(project, 'edit playbook', 'EditPlaybook')
    add(project, `toolchains for ${ctx.project}`, 'Toolchains')
    add(project, `open the repository of ${ctx.project}`, 'OpenRepo')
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
  add({ kind: 'millhouse' }, 'contexts', 'Contexts')
  add({ kind: 'millhouse' }, 'keys', 'Keys')
  add({ kind: 'millhouse' }, 'claude token', 'ClaudeToken')
  add({ kind: 'millhouse' }, 'add computer', 'AddComputer')
  return ctx.off ? v.filter((c) => WORKS_OFF.has(c.act)) : v
}

export type JumpItem =
  | { kind: 'command'; act: JumpAct; part?: Part }
  | { kind: 'project'; name: string }
  | { kind: 'ticket'; id: string }
  /** Show this computer's board (this computer: its own name). */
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
    if (ok(`${sectionName(c.section)} ${c.name}`)) out.push({ section: c.section, item: { kind: 'command', act: c.act, ...(c.part ? { part: c.part } : {}) }, line: c.name })
  }
  const goto: Section = { kind: 'goto' }
  // As in the terminal app: `computer <name>`, every computer, this Mac first.
  for (const n of ctx.computers ?? []) {
    const line = `computer ${n}`
    if (ok(`${sectionName(goto)} ${line}`)) out.push({ section: goto, item: { kind: 'computer', name: n }, line })
  }
  const mh: Section = { kind: 'millhouse' }
  for (const n of (ctx.computers ?? []).filter((n) => n !== thisComputer())) {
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
