import { tileColor, tileLetter } from './theme'
import { projectMarks } from './projects'
import type { ProjectMark } from './projects'
import type { ProjectEntry } from './types'

export interface PickItem {
  value: string
  label: string
  /** Right-aligned, e.g. the repo. */
  detail?: string
  tile?: { letter: string; color: string }
  marks?: ProjectMark[]
  /** CSS colour of a leading ● (the status picker). */
  dot?: string
  recent?: boolean
}

/** Case-insensitive substring match on the label; the order is kept. */
export function filterItems(items: PickItem[], query: string): PickItem[] {
  const q = query.trim().toLowerCase()
  if (q === '') return items
  return items.filter((i) => i.label.toLowerCase().includes(q))
}

/** The label split at the first match of `query`, for the highlight. */
export function matchParts(label: string, query: string): { text: string; hit: boolean }[] {
  const q = query.trim().toLowerCase()
  const at = q === '' ? -1 : label.toLowerCase().indexOf(q)
  if (at < 0) return [{ text: label, hit: false }]
  const parts = [
    { text: label.slice(0, at), hit: false },
    { text: label.slice(at, at + q.length), hit: true },
    { text: label.slice(at + q.length), hit: false },
  ]
  return parts.filter((p) => p.text !== '')
}

export function pickerHeader(shown: number, total: number, noun: string, query: string): string {
  return query.trim() === '' ? `type to filter · ${total} ${noun}` : `${shown} of ${total} ${noun}`
}

export type PickerStep =
  | { kind: 'open' }
  | { kind: 'move'; active: number }
  | { kind: 'pick'; index: number }
  | { kind: 'close' }
  | null

/** What a key does to a picker; `rows` counts the `+ new` row too. */
export function pickerKey(key: string, s: { open: boolean; active: number; rows: number }): PickerStep {
  if (!s.open) return key === 'ArrowDown' || key === 'ArrowUp' ? { kind: 'open' } : null
  switch (key) {
    case 'ArrowDown':
    case 'ArrowUp': {
      if (s.rows === 0) return null
      const d = key === 'ArrowDown' ? 1 : -1
      return { kind: 'move', active: (s.active + d + s.rows) % s.rows }
    }
    case 'Enter':
      return s.rows === 0 ? null : { kind: 'pick', index: s.active }
    case 'Escape':
      return { kind: 'close' }
    default:
      return null
  }
}

const GITHUB = 'https://github.com/'

/** The project rows: the recent one first, each with its tile, marks and repo. */
export function projectItems(projects: ProjectEntry[], recent: string | null): PickItem[] {
  const items = projects.map((p): PickItem => {
    const item: PickItem = {
      value: p.name,
      label: p.name,
      tile: { letter: tileLetter(p.name), color: tileColor(p.name) },
      marks: projectMarks(p.counts),
    }
    if (p.repo_url) item.detail = p.repo_url.replace(GITHUB, '')
    if (p.name === recent) item.recent = true
    return item
  })
  const at = items.findIndex((i) => i.recent)
  return at > 0 ? [items[at], ...items.slice(0, at), ...items.slice(at + 1)] : items
}
