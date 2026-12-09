import { meterLevel, usd, usdShort, type Level } from './usage'
import type { PlanStep, RunnerStep, Status, TicketPlan } from './types'

export type StepState = 'done' | 'running' | 'not_started'

export interface PlanRow {
  index: number
  name: string
  kind: PlanStep['kind']
  state: StepState
}

/** The plan's steps, numbered from 1, marked by the runner's current step. */
export function planRows(plan: TicketPlan, entry: RunnerStep | null, status: Status): PlanRow[] {
  return plan.steps.map((s, i) => {
    const index = i + 1
    let state: StepState = 'not_started'
    if (status === 'done') state = 'done'
    else if (entry) state = index < entry.index ? 'done' : index === entry.index ? 'running' : 'not_started'
    return { index, name: s.name, kind: s.kind, state }
  })
}

/** The playbook files, or a dash. */
export function playbookLine(plan: TicketPlan | null): string {
  return plan && plan.files.length > 0 ? plan.files.join(', ') : '–'
}

/** "2 of 3" when the attempt and the attempt limit are both known. */
export function tryLine(entry: RunnerStep | null, plan: TicketPlan | null): string | null {
  if (!entry || !plan) return null
  return `${entry.attempt} of ${plan.attempts}`
}

/** The budget bar; null without a budget. */
export function budget(plan: TicketPlan | null, spent: number | null): { used: number; level: Level; text: string } | null {
  const max = plan?.run_max_usd
  if (max == null) return null
  const s = spent ?? 0
  const used = max > 0 ? s / max : 1
  return { used, level: meterLevel(used), text: `${usd(s)} / ${usdShort(max)}` }
}
