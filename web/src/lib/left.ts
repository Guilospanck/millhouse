/**
 * The left part, as the terminal app draws it (src/tui/view/left.rs): the computer whose
 * board is shown, then each project with the agents working in it, then the usage block.
 * The keys walk the project and agent rows (`left_rows` and `step_left`,
 * src/tui/actions/select.rs).
 */
import { groupByStatus } from './board'
import { projectLine, waitsForImage } from './image-box'
import { thisComputer } from './computer'
import { projectMarks, type ProjectMark } from './projects'
import { expiryPhrase } from './toasts'
import { tokenForProject } from './token-box'
import { age } from './usage'
import type { ProjectEntry, RunnerStatus, StatusCounts, Summary, LinkState, Ticket } from './types'

/** The note of a computer's header row (`header_note`, src/computers/overview.rs). */
export function groupNote(s: Summary, nowMs: number): string {
  switch (s.state) {
    case 'local':
      return 'local'
    case 'connected':
      return 'ssh'
    case 'connecting':
    case 'idle':
      return 'connecting…'
    case 'not_running':
      return 'server not running'
    case 'off': {
      if (s.why) return s.why
      const at = s.seen ? Date.parse(s.seen) : NaN
      return Number.isNaN(at) ? 'off' : `off · seen ${age(Math.floor((nowMs - at) / 1000))}`
    }
  }
}

/** The colour of a computer's header dot (`group_rows`, src/tui/view/left.rs): `up` green, `connecting` the working colour, `off` red. */
export function dotTone(state: LinkState): 'up' | 'connecting' | 'off' {
  switch (state) {
    case 'local':
    case 'connected':
      return 'up'
    case 'connecting':
    case 'idle':
      return 'connecting'
    case 'off':
    case 'not_running':
      return 'off'
  }
}

/** Off, or its millhouse server is not running: nothing of it is shown. */
export const isOff = (s: Summary | undefined): boolean => s?.state === 'off' || s?.state === 'not_running'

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
  /** `GitHub token needed`: no token is stored, and the row is not showing the `t:` hint. */
  tokenNeeded: boolean
  /** `⚠ needs an image`, or what the image work of the project's sandbox is doing (`project_line`). */
  image: { warn: boolean; text: string; hint: boolean } | null
  /** The image's key hint (`T then b builds it`): the selected project only. */
  imageHint: boolean
  agents: AgentLine[]
  /** Its context (`personal`, `work`), drawn after the name in its colour. */
  context: string | null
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
    const selected = sel.project === p.name
    const hint = selected && sel.ticket === null ? projectHint(p) : null
    const image = projectLine(p, mine.some(waitsForImage))
    return {
      name: p.name,
      marks: projectMarks(p.counts),
      removing: !!p.removing,
      token: mine.some((t) => t.status === 'blocked' && t.blocked_kind === 'github_token'),
      hint,
      tokenNeeded: hint === null && tokenForProject(p) && (d === null || d === undefined),
      warn: d !== null && d !== undefined && d <= 7 ? `⚠ token ${expiryPhrase(d)}` : null,
      image,
      imageHint: selected && !!image?.hint,
      agents,
      context: p.context ?? null,
      problem: p.problem,
    }
  })
}

/** One computer of the project list: its header row and the rows under it. */
export interface Group {
  name: string
  state: LinkState
  note: string
  /** Not off: its header is not red. */
  on: boolean
  /** It holds the selected project: its header gets `▸` and the name bold bright. */
  holds: boolean
  rows: ProjectRow[]
}

/** The board as the page holds it (the computer it shows, and whether that data is in and not off). */
export interface BoardData {
  computer: string
  projects: ProjectEntry[]
  tickets: Ticket[]
  runner: RunnerStatus | null
  loaded: boolean
  off: boolean
}

/** The rows of a computer known by the overview only (`summary_rows`). */
function summaryRows(s: Summary): ProjectRow[] {
  return s.projects.map((p) => ({
    name: p.name,
    marks: projectMarks({ needs_you: p.needs_you, working: p.working, blocked: p.blocked } as StatusCounts),
    removing: !!p.removing,
    token: !!p.token_blocked,
    hint: null,
    tokenNeeded: !!p.token_missing,
    warn: p.token_warn ?? null,
    image: p.image ? { warn: p.image.warn, text: p.image.text, hint: false } : null,
    imageHint: false,
    context: p.context ?? null,
    agents: s.agents
      .filter((a) => a.project === p.name && (a.status === 'working' || a.status === 'needs_you'))
      .map((a) => ({ ticket: a.ticket, asking: a.status === 'needs_you', runs: a.status === 'working' })),
  }))
}

/**
 * The groups of the project list, one per computer of the overview in its order (before the
 * first overview: one `this Mac` group that is connecting). The board's computer, once its
 * board is in and not off, is drawn from the board itself; the others from their summary;
 * an off one has its header only.
 */
export function groupRows(
  overview: Summary[],
  board: BoardData,
  sel: { computer: string; project: string | null; ticket: string | null },
  nowMs: number = Date.now(),
): Group[] {
  const list: Summary[] = overview.length > 0 ? overview : [{ name: thisComputer(), state: 'idle', projects: [], agents: [] }]
  return list.map((s) => {
    const off = isOff(s)
    let rows: ProjectRow[] = []
    if (!off) {
      rows =
        s.name === board.computer && board.loaded && !board.off && board.projects.length > 0
          ? leftRows(board.projects, board.tickets, board.runner, sel.computer === s.name ? sel : { project: null, ticket: null })
          : summaryRows(s)
    }
    return { name: s.name, state: s.state, note: groupNote(s, nowMs), on: !off, holds: sel.computer === s.name && sel.project !== null, rows }
  })
}

/** The board title's computer and project (`board_title`, src/tui/view/board.rs): `this` for this computer. The computer part shrinks first. */
export function boardTitleParts(computer: string, project: string | null): { computer: string; project: string } | null {
  if (project === null) return null
  return { computer: computer === thisComputer() ? 'this' : computer, project }
}

/** A row the keys walk: a project, or an agent (its ticket), of a computer. */
export type LeftRow = { computer: string; project: string } | { computer: string; ticket: string; project: string }

export function walkGroups(groups: Group[]): LeftRow[] {
  return groups.flatMap((g) =>
    g.rows.flatMap((r) => [{ computer: g.name, project: r.name }, ...r.agents.map((a) => ({ computer: g.name, ticket: a.ticket, project: r.name }))]),
  )
}

/** `j/k` on the left part: one row across computers, no wrapping; none selected: the first or the last. */
export function stepLeft(
  rows: LeftRow[],
  sel: { computer: string; project: string | null; ticket: string | null },
  down: boolean,
): LeftRow | null {
  if (rows.length === 0) return null
  const cur = rows.findIndex((r) =>
    r.computer === sel.computer && ('ticket' in r ? r.ticket === sel.ticket : sel.ticket === null && r.project === sel.project),
  )
  const i = cur < 0 ? (down ? 0 : rows.length - 1) : Math.min(Math.max(cur + (down ? 1 : -1), 0), rows.length - 1)
  return rows[i]
}

/** The `data-row` of a left row: the computer, then the project's name, or `@` and the ticket of an agent row. */
export const rowKey = (r: LeftRow): string => `${r.computer}|${'ticket' in r ? `@${r.ticket}` : r.project}`
