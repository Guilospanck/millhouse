/**
 * The left part, as the terminal app draws it (src/tui/view/left.rs): the computer whose
 * board is shown, then each project with the agents working in it, then the usage block.
 * The keys walk the project and agent rows (`left_rows` and `step_left`,
 * src/tui/actions/select.rs).
 */
import { groupByStatus } from './board'
import { THIS_MAC } from './computer'
import { projectMarks, type ProjectMark } from './projects'
import { expiryPhrase } from './toasts'
import { tokenForProject } from './token-box'
import type { ComputerEntry, ProjectEntry, RunnerStatus, Ticket } from './types'

/** The head row: `● name  local` (or `ssh`; `off` in red when it was not seen lately). */
export interface ComputerHead {
  name: string
  on: boolean
  note: 'local' | 'ssh' | 'off'
}

/** Seen in the last 2 minutes; unknown counts as seen (`computer_on`). */
export function computerOn(c: ComputerEntry | undefined, now: number): boolean {
  if (c?.state === 'error') return false
  const t = c?.seen ? Date.parse(c.seen) : NaN
  return Number.isNaN(t) || now - t < 120_000
}

/** The head row for the computer shown, from the list of computers (this Mac first). */
export function computerHead(list: ComputerEntry[], shown: string, now: number): ComputerHead {
  const c = list.find((x) => x.name === shown) ?? (shown === THIS_MAC ? list[0] : undefined)
  const on = computerOn(c, now)
  const local = c?.local ?? shown === THIS_MAC
  return { name: shown, on, note: !on ? 'off' : local ? 'local' : 'ssh' }
}

/** A row under a project: an agent of one of its asking or working tickets. */
export interface AgentLine {
  ticket: string
  asking: boolean
  /** Working and the runner has it (the terminal app spins it); else it is drawn stopped. */
  runs: boolean
}

export interface ProjectRow {
  name: string
  marks: ProjectMark[]
  removing: boolean
  /** A ticket of the project is blocked on the GitHub token: `🔑 token`. */
  token: boolean
  /** `t: set the GitHub token` or `t: renew …` under the selected project, when no ticket is selected. */
  hint: string | null
  /** `⚠ token expires in N days` when 7 days or fewer are left. */
  warn: string | null
  agents: AgentLine[]
  problem?: string
}

/** `project_hint`: why the selected project row wants the token box, if it does. */
export function projectHint(p: ProjectEntry | undefined): string | null {
  if (!p || !tokenForProject(p)) return null
  const d = p.github_token?.days_left
  if (d === null || d === undefined) return 't: set the GitHub token'
  return d <= 7 ? 't: renew the GitHub token' : null
}

export function leftRows(
  projects: ProjectEntry[],
  tickets: Ticket[],
  runner: RunnerStatus | null,
  sel: { project: string | null; ticket: string | null },
): ProjectRow[] {
  return projects.map((p) => {
    const mine = tickets.filter((t) => t.project === p.name)
    const g = groupByStatus(mine.map((ticket) => ({ kind: 'ok' as const, ticket, problems: [] })))
    const agents: AgentLine[] = [
      ...g.needs_you.map((t) => ({ ticket: t.id, asking: true, runs: false })),
      ...g.working.map((t) => ({ ticket: t.id, asking: false, runs: !!runner?.tickets?.some((e) => e.id === t.id) })),
    ]
    const d = p.github_token?.days_left
    return {
      name: p.name,
      marks: projectMarks(p.counts),
      removing: !!p.removing,
      token: mine.some((t) => t.status === 'blocked' && t.blocked_kind === 'github_token'),
      hint: sel.project === p.name && sel.ticket === null ? projectHint(p) : null,
      warn: d !== null && d !== undefined && d <= 7 ? `⚠ token ${expiryPhrase(d)}` : null,
      agents,
      problem: p.problem,
    }
  })
}

/** A row the keys walk: a project, or an agent (its ticket). */
export type LeftRow = { project: string } | { ticket: string; project: string }

export function walkRows(rows: ProjectRow[]): LeftRow[] {
  return rows.flatMap((r) => [{ project: r.name }, ...r.agents.map((a) => ({ ticket: a.ticket, project: r.name }))])
}

/** `j/k` on the left part: one row, no wrapping; none selected: the first or the last. */
export function stepLeft(rows: LeftRow[], sel: { project: string | null; ticket: string | null }, down: boolean): LeftRow | null {
  if (rows.length === 0) return null
  const cur = rows.findIndex((r) => ('ticket' in r ? r.ticket === sel.ticket : sel.ticket === null && r.project === sel.project))
  const i = cur < 0 ? (down ? 0 : rows.length - 1) : Math.min(Math.max(cur + (down ? 1 : -1), 0), rows.length - 1)
  return rows[i]
}

/** The `data-row` of a left row: the project's name, or `@` and the ticket of an agent row. */
export const rowKey = (r: LeftRow): string => ('ticket' in r ? `@${r.ticket}` : r.project)
