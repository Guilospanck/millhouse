import { describe, expect, it } from 'vitest'
import { budget, planRows, playbookLine, tryLine } from './plan'
import type { RunnerStep, TicketPlan } from './types'

const plan = (over: Partial<TicketPlan> = {}): TicketPlan => ({
  files: [],
  steps: [
    { name: 'a', kind: 'run' },
    { name: 'b', kind: 'instruction' },
    { name: 'c', kind: 'skill' },
    { name: 'd', kind: 'run' },
  ],
  run_max_usd: null,
  attempts: 3,
  ...over,
})

const entry = (over: Partial<RunnerStep> = {}): RunnerStep => ({
  id: 't',
  step: 'b',
  index: 2,
  total: 4,
  attempt: 2,
  ...over,
})

describe('plan', () => {
  it('an empty plan has no rows', () => {
    expect(planRows(plan({ steps: [] }), entry(), 'working')).toEqual([])
    expect(planRows(plan({ steps: [] }), null, 'done')).toEqual([])
  })

  it('marks steps by the runner index', () => {
    const states = (rows: { state: string }[]) => rows.map((r) => r.state)
    expect(states(planRows(plan(), entry({ index: 2 }), 'working'))).toEqual(['done', 'running', 'not_started', 'not_started'])
    expect(states(planRows(plan(), null, 'done'))).toEqual(['done', 'done', 'done', 'done'])
    expect(states(planRows(plan(), null, 'queued'))).toEqual(['not_started', 'not_started', 'not_started', 'not_started'])
    expect(planRows(plan(), null, 'queued')[0]).toMatchObject({ index: 1, name: 'a', kind: 'run' })
  })

  it('playbook and try lines', () => {
    expect(playbookLine(plan({ files: ['bob.toml'] }))).toBe('bob.toml')
    expect(playbookLine(plan({ files: ['a.toml', 'b.toml'] }))).toBe('a.toml, b.toml')
    expect(playbookLine(plan())).toBe('–')
    expect(playbookLine(null)).toBe('–')
    expect(tryLine(entry({ attempt: 2 }), plan({ attempts: 3 }))).toBe('2 of 3')
    expect(tryLine(null, plan())).toBeNull()
    expect(tryLine(entry(), null)).toBeNull()
  })

  it('budget bar', () => {
    expect(budget(plan({ run_max_usd: 5 }), 1.25)).toEqual({ used: 0.25, level: 'ok', text: '$1.25 / $5' })
    const hot = budget(plan({ run_max_usd: 2.5 }), 2.4)
    expect(hot?.level).toBe('red')
    expect(hot?.text).toBe('$2.40 / $2.50')
    expect(budget(plan({ run_max_usd: 0 }), 1)?.used).toBe(1)
    expect(budget(plan(), 1)).toBeNull()
    expect(budget(null, 1)).toBeNull()
    expect(budget(plan({ run_max_usd: 5 }), null)?.text).toBe('$0.00 / $5')
  })
})
