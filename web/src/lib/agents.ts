import type { ProjectEntry, RunnerStatus, Ticket } from './types'

export type AgentMark = 'needs_you' | 'working' | 'preparing' | 'idle'

export const MARK_GLYPH: Record<AgentMark, string> = { working: '●', needs_you: '◆', preparing: '◌', idle: '○' }

export interface AgentRow {
  project: string
  ticket: string
  title: string
  mark: AgentMark
  stepLine: string
  hasSession: boolean
  /** The current step is a Claude step: its session is the one being started. */
  onClaudeStep: boolean
}

const RANK: Record<AgentMark, number> = { needs_you: 0, working: 1, preparing: 2, idle: 3 }

/** The kept Claude session's id of a ticket, when one is kept. */
export function keptSession(r: RunnerStatus | null, id: string): string | null {
  const s = r?.chat?.[id]?.session_id
  return s ? s : null
}

function markOf(status: string, hasSession: boolean): AgentMark | null {
  if (status === 'needs_you' && hasSession) return 'needs_you'
  if (status === 'working') return hasSession ? 'working' : 'preparing'
  if (status === 'in_review' && hasSession) return 'idle'
  return null
}

/**
 * Every listed agent, grouped by project (the project list's order, then projects only
 * tickets name), within a project: needs you, working, preparing, in review; ties keep
 * the ticket list's order.
 */
export function agentRows(tickets: Ticket[], runner: RunnerStatus | null, projects: ProjectEntry[]): AgentRow[] {
  const names = projects.map((p) => p.name)
  for (const t of tickets) {
    const p = t.project ?? ''
    if (!names.includes(p)) names.push(p)
  }
  const rows: AgentRow[] = []
  for (const project of names) {
    const mine: AgentRow[] = []
    for (const t of tickets) {
      if ((t.project ?? '') !== project) continue
      const hasSession = keptSession(runner, t.id) !== null
      const mark = markOf(t.status, hasSession)
      if (!mark) continue
      const entry = runner?.tickets?.find((e) => e.id === t.id)
      let stepLine: string
      if (mark === 'idle') stepLine = 'in review'
      else if (!entry) stepLine = mark === 'preparing' ? 'preparing' : ''
      else if (!entry.claude && t.status === 'working') stepLine = entry.step
      else stepLine = `${entry.step} ${entry.index}/${entry.total}` + (entry.attempt != null ? ` · try ${entry.attempt}` : '')
      mine.push({ project, ticket: t.id, title: t.title ?? '', mark, stepLine, hasSession, onClaudeStep: entry?.claude === true })
    }
    mine.sort((a, b) => RANK[a.mark] - RANK[b.mark]) // stable
    rows.push(...mine)
  }
  return rows
}

/** `j/k` in the list: the next or previous agent (no wrapping; none selected: first or last). */
export function selectAgent(rows: AgentRow[], sel: string | null, dir: 1 | -1): string | null {
  if (rows.length === 0) return null
  const cur = rows.findIndex((r) => r.ticket === sel)
  const i = cur < 0 ? (dir > 0 ? 0 : rows.length - 1) : Math.min(Math.max(cur + dir, 0), rows.length - 1)
  return rows[i].ticket
}

/** Tab: the next agent, wrapping; none selected: the first. */
export function nextTab(rows: AgentRow[], sel: string | null): string | null {
  if (rows.length === 0) return null
  const cur = rows.findIndex((r) => r.ticket === sel)
  return rows[(cur + 1) % rows.length].ticket
}

/** The indexes where a project group starts. */
export function groupStarts(rows: AgentRow[]): Set<number> {
  const out = new Set<number>()
  rows.forEach((r, i) => {
    if (i === 0 || rows[i - 1].project !== r.project) out.add(i)
  })
  return out
}

/** `step_name` of the terminal app: the step line without its `i/n` and its try. */
export function stepName(line: string): string {
  const head = line.split(' · ')[0]
  const at = head.lastIndexOf(' ')
  return at >= 0 && head.slice(at + 1).includes('/') ? head.slice(0, at) : head
}

/** The selected agent's ticket, or null once the ticket is gone. */
export function staleSelection(sel: string | null, ids: string[]): string | null {
  return sel !== null && ids.includes(sel) ? sel : null
}
