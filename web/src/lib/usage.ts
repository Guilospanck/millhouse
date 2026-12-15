import { thisComputer } from './computer'
import type { CostToday, UsageReading } from './types'

/** A reading older than this shows a dash. */
export const STALE_MS = 30 * 60 * 1000
export const SPARK = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
export const NO_READING = 'no reading yet'
export const USAGE_TITLE = 'claude usage'

/** The block's title: the computer is named when it is not this computer. */
export const usageTitle = (computer: string): string => (computer === thisComputer() ? USAGE_TITLE : `${USAGE_TITLE} · ${computer}`)

export type Level = 'ok' | 'amber' | 'red'

export interface UsageRow {
  name: string
  used: number
  value: string
  level: Level
  age: string | null
}

/** "now", "12m ago", "3h ago", "2d ago". */
export function age(secs: number): string {
  const s = Math.max(0, secs)
  if (s < 60) return 'now'
  if (s < 3600) return `${Math.floor(s / 60)}m ago`
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`
  return `${Math.floor(s / 86400)}d ago`
}

/** The level of a used share (0 to 1): amber from 80%, red from 95%. */
export function meterLevel(used: number): Level {
  if (used >= 0.95) return 'red'
  if (used >= 0.8) return 'amber'
  return 'ok'
}

export function usd(v: number): string {
  return `$${v.toFixed(2)}`
}

/** A budget as typed: "$5" for whole dollars, else two decimals. */
export function usdShort(v: number): string {
  return Number.isInteger(v) ? `$${v.toFixed(0)}` : usd(v)
}

/** Rows of the usage block; null when there is no reading to show. */
export function usageRows(r: Partial<UsageReading> | null, nowMs: number): UsageRow[] | null {
  const windows = r?.windows
  if (!windows || windows.length === 0) return null
  const readMs = r.read_at ? Date.parse(r.read_at) : NaN
  const hasRead = !Number.isNaN(readMs)
  const diff = nowMs - readMs
  const readAge = hasRead ? age(Math.floor(diff / 1000)) : null
  const expired = !hasRead || diff > STALE_MS
  return windows.map((w) => {
    const used = w.utilization ?? 0
    return {
      name: w.name ?? '?',
      used: expired ? 0 : used,
      value: expired ? '–' : `${Math.round(used * 100)}%`,
      level: meterLevel(expired ? 0 : used),
      age: readAge,
    }
  })
}

/** The "today" line: total spend and one spark char per hour. */
export function today(c: CostToday | null): { total: string; spark: string } {
  if (!c) return { total: '–', spark: '' }
  const hours = c.hours ?? []
  const max = hours.reduce((m, h) => Math.max(m, h), 0)
  const spark = hours
    .map((h) => (max <= 0 || h <= 0 ? SPARK[0] : SPARK[Math.min(7, Math.round((h / max) * 7))]))
    .join('')
  return { total: usd(c.total_usd ?? 0), spark }
}
