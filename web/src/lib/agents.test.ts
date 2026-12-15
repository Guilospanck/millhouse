import { describe, expect, it } from 'vitest'
import { agentRows, groupStarts, keptSession, nextTab, overviewAgentRows, selectAgent, staleSelection, stepName, type AgentRow } from './agents'
import type { ProjectEntry, RunnerStatus, Status, Summary, Ticket } from './types'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

function t(id: string, project: string, status: Status): Ticket {
  return { id, title: `title ${id}`, project, tags: [], priority: 'normal', status, created_at: '', attachments: [], history: [], description: '' } as unknown as Ticket
}

function runner(entries: [string, string, boolean, boolean][]): RunnerStatus {
  const chat: Record<string, { session: boolean; session_id: string; queued: []; start: null }> = {}
  for (const e of entries) if (e[3]) chat[e[0]] = { session: true, session_id: 'sess', queued: [], start: null }
  return {
    running: true,
    reason: null,
    tickets: entries.map(([id, step, claude]) => ({ id, step, index: 2, total: 4, attempt: 1, claude })),
    chat,
  }
}

const projects = [{ name: 'p' }] as unknown as ProjectEntry[]

function row(ticket: string, project: string): AgentRow {
  return { computer: HERE, project, ticket, title: '', mark: 'working', stepLine: '', hasSession: true, onClaudeStep: true }
}

describe('agent rows', () => {
  it('rows follow membership and order', () => {
    const tickets = [
      t('R1', 'p', 'in_review'),
      t('W1', 'p', 'working'),
      t('P1', 'p', 'working'),
      t('N1', 'p', 'needs_you'),
      t('W2', 'p', 'working'),
      t('B1', 'p', 'backlog'),
      t('Q1', 'p', 'queued'),
      t('D1', 'p', 'done'),
      t('R2', 'p', 'in_review'),
      t('X1', 'q', 'working'),
    ]
    const r = runner([
      ['R1', 'agent', true, true],
      ['W1', 'agent', true, true],
      ['P1', 'prepare', false, false],
      ['N1', 'agent', true, true],
      ['W2', 'agent', true, true],
      ['X1', 'prepare', false, false],
    ])
    const rows = agentRows(tickets, r, projects)
    expect(rows.map((x) => x.ticket)).toEqual(['N1', 'W1', 'W2', 'P1', 'R1', 'X1'])
    expect(rows[0].mark).toBe('needs_you')
    expect(rows[1].mark).toBe('working')
    expect(rows[3].mark).toBe('preparing')
    expect(rows[3].hasSession).toBe(false)
    expect(rows[4].mark).toBe('idle')
    expect(rows[0].project).toBe('p')
    expect(rows[0].title).toBe('title N1')
    expect(rows[0].stepLine).toBe('agent 2/4 · try 1')
  })

  it('in review says in review', () => {
    const r: RunnerStatus = { running: true, reason: null, chat: { R1: { session: true, session_id: 'sess', queued: [], start: null } } }
    const rows = agentRows([t('R1', 'p', 'in_review')], r, projects)
    expect(rows[0].mark).toBe('idle')
    expect(rows[0].stepLine).toBe('in review')
  })

  it('preparing ticket shows its prepare line', () => {
    const r = runner([['P1', 'prepare', false, false]])
    const rows = agentRows([t('P1', 'p', 'working')], r, projects)
    expect(rows[0].mark).toBe('preparing')
    expect(rows[0].stepLine).toBe('prepare')
    expect(agentRows([t('P1', 'p', 'working')], null, projects)[0].stepLine).toBe('preparing')
  })

  it('kept session needs a non-empty id', () => {
    const r = runner([['A', 'agent', true, true]])
    expect(keptSession(r, 'A')).toBe('sess')
    expect(keptSession(r, 'B')).toBeNull()
    expect(keptSession(null, 'A')).toBeNull()
  })

  it('select and tab', () => {
    const rows = ['A', 'B', 'C'].map((i) => row(i, 'p'))
    expect(selectAgent(rows, null, 1)?.ticket).toBe('A')
    expect(selectAgent(rows, null, -1)?.ticket).toBe('C')
    expect(selectAgent(rows, 'C', 1)?.ticket).toBe('C')
    expect(selectAgent(rows, 'A', -1)?.ticket).toBe('A')
    expect(nextTab(rows, 'C')?.ticket).toBe('A')
    expect(nextTab(rows, null)?.ticket).toBe('A')
    expect(nextTab([], null)).toBeNull()
  })

  it('group starts', () => {
    expect(groupStarts([row('A', 'p'), row('B', 'p'), row('C', 'q')])).toEqual(new Set([0, 2]))
  })
})

describe('stepName', () => {
  it('drops the i/n counter and everything after the first dot', () => {
    expect(stepName('plan 2/5 · try 2')).toBe('plan')
    expect(stepName('code review 3/5 · try 1')).toBe('code review')
    expect(stepName('implement')).toBe('implement')
    expect(stepName('implement · try 2')).toBe('implement')
  })
})

describe('staleSelection', () => {
  it('keeps a selection only while its agent is listed', () => {
    const rows = agentRows([t('A', 'p', 'working'), t('B', 'p', 'backlog')], runner([['A', 'agent', true, true]]), [])
    const listed = rows.map((r) => r.ticket)
    expect(staleSelection('A', listed)).toBe('A')
    // B still exists but is no agent: the selection goes, as Rust select_from_board.
    expect(staleSelection('B', listed)).toBeNull()
  })

  it('keeps a selection whose ticket exists, clears one that is gone', () => {
    expect(staleSelection('A', ['A', 'B'])).toBe('A')
    expect(staleSelection('A', ['B'])).toBeNull()
    expect(staleSelection(null, ['B'])).toBeNull()
  })
})

describe('overviewAgentRows', () => {
  it('groups agents of every computer, the board one from the board', () => {
    const ag = (ticket: string, status: Status, over = {}) => ({ ticket, project: 'api', title: `title ${ticket}`, status, since: '', has_session: true, ...over })
    const overview: Summary[] = [
      { name: HERE, state: 'local', projects: [], agents: [ag('stale/1', 'working')] },
      {
        name: 'mini',
        state: 'connected',
        projects: [],
        agents: [
          ag('api/T-1', 'needs_you'),
          ag('api/T-2', 'working', { step: 'build', index: 2, total: 5, attempt: 2, claude: true }),
          ag('api/T-3', 'working', { has_session: false }),
          ag('api/T-4', 'in_review'),
          ag('api/T-5', 'blocked'),
        ],
      },
      { name: 'box', state: 'off', projects: [], agents: [ag('api/T-9', 'working')] },
    ]
    const boardRows = [{ ...row('B1', 'p'), computer: HERE }]
    const got = overviewAgentRows(overview, HERE, boardRows)
    expect(got.map((r) => [r.computer, r.ticket, r.mark, r.stepLine])).toEqual([
      [HERE, 'B1', 'working', ''],
      ['mini', 'api/T-1', 'needs_you', ''],
      ['mini', 'api/T-2', 'working', 'build 2/5 · try 2'],
      ['mini', 'api/T-3', 'preparing', 'preparing'],
      ['mini', 'api/T-4', 'idle', 'in review'],
    ])
    expect(got[2].onClaudeStep).toBe(true)
    expect(groupStarts(got)).toEqual(new Set([0, 1]))
    expect(overviewAgentRows([], HERE, boardRows)).toEqual(boardRows)
  })
})
