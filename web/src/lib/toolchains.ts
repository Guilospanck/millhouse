// The toolchains box's rules (`T` on a project). Mirrors src/tui/toolchains_box.rs: the same
// rows, keys, state words and what a saved change says.
import { clean } from './project-actions'
import { cleanLines } from './rich'
import type { ToolchainState, ToolchainsInfo } from './types'

export type Phase = { kind: 'editing' } | { kind: 'saving' } | { kind: 'saved'; lines: string[] }

export interface Row {
  id: string
  label: string
  selected: boolean
  source: string | null
  foundIn: string[]
  state: string | null
}

export interface ToolchainsBox {
  project: string
  rows: Row[]
  cursor: number
  image: string | null
  contextImage: string | null
  /** Advice from the server: image builds need Docker or Podman and none answers. */
  note: string | null
  phase: Phase
  /** Why the last save did not go through; the edits stay. */
  error: string | null
}

export type Out = { kind: 'none' } | { kind: 'close' } | { kind: 'save'; ids: string[] } | { kind: 'image' }

/** What a state means for the owner. */
export function stateText(state: string): string {
  switch (state as ToolchainState) {
    case 'ready':
      return 'ready'
    case 'home':
      return 'installs at the next run'
    case 'needs_image':
      return 'needs a new image'
    case 'suggested':
      return 'suggested: found in a subfolder; needs a new image'
    default:
      return 'not checked yet'
  }
}

/** The box for `GET /api/projects/{name}/toolchains`; null without the project or the catalog. */
export function toolchainsBox(v: ToolchainsInfo): ToolchainsBox | null {
  if (!v.project || !Array.isArray(v.catalog)) return null
  const mine = Array.isArray(v.toolchains) ? v.toolchains : []
  const rows: Row[] = v.catalog.map((c) => {
    const own = mine.find((t) => t.id === c.id)
    return {
      id: c.id,
      label: clean(c.label ?? c.id),
      selected: own !== undefined,
      source: own ? clean(own.source) : null,
      foundIn: (own?.found_in ?? []).map(clean),
      state: own ? clean(own.state) : null,
    }
  })
  if (rows.length === 0) return null
  return {
    project: v.project,
    rows,
    cursor: 0,
    image: v.image ? clean(v.image) : null,
    contextImage: v.context_image ? clean(v.context_image) : null,
    note: v.runtime_note ? cleanLines(v.runtime_note) : null,
    phase: { kind: 'editing' },
    error: null,
  }
}

/** The ids checked now, in catalog order. */
export const selectedIds = (b: ToolchainsBox): string[] => b.rows.filter((r) => r.selected).map((r) => r.id)

/** One row as it is shown: `[x] Go   installs at the next run · set by you`. */
export function rowText(r: Row): string {
  let s = `${r.selected ? '[x]' : '[ ]'} ${r.label.padEnd(8)}`
  if (r.selected) {
    s += ` ${r.state === null ? 'will be added' : stateText(r.state)}`
    if (r.source === 'detected' && r.foundIn.length > 0) s += ` · found in ${r.foundIn.join(', ')}`
    else if (r.source === 'owner') s += ' · set by you'
  }
  return s.trimEnd()
}

/** A key in the box: j/k and the arrows move, space toggles, enter saves, b opens the image box, escape cancels. */
export function toolchainsKey(b: ToolchainsBox, key: string): { box: ToolchainsBox; out: Out } {
  const none: Out = { kind: 'none' }
  if (b.phase.kind === 'saving') return { box: b, out: key === 'Escape' ? { kind: 'close' } : none }
  if (b.phase.kind === 'saved') return { box: b, out: { kind: key === 'b' ? 'image' : 'close' } }
  const last = b.rows.length - 1
  switch (key) {
    case 'Escape':
      return { box: b, out: { kind: 'close' } }
    case 'b':
      return { box: b, out: { kind: 'image' } }
    case 'Enter':
      return { box: { ...b, error: null }, out: { kind: 'save', ids: selectedIds(b) } }
    case 'ArrowDown':
    case 'j':
      return { box: { ...b, cursor: Math.min(b.cursor + 1, last) }, out: none }
    case 'ArrowUp':
    case 'k':
      return { box: { ...b, cursor: Math.max(b.cursor - 1, 0) }, out: none }
    case ' ':
      return { box: toggle(b, b.cursor), out: none }
    default:
      return { box: b, out: none }
  }
}

export function toggle(b: ToolchainsBox, i: number): ToolchainsBox {
  return { ...b, cursor: i, rows: b.rows.map((r, j) => (j === i ? { ...r, selected: !r.selected } : r)) }
}

/** What a saved change does and when, from the answer of `PUT .../toolchains`. */
export function savedLines(v: Partial<Record<'next_run' | 'needs_image' | 'removed', string[]>>): string[] {
  const ids = (k: 'next_run' | 'needs_image' | 'removed') => (Array.isArray(v[k]) ? v[k]!.map(clean) : [])
  const out: string[] = []
  const next = ids('next_run')
  if (next.length > 0) out.push(`installs ${next.join(', ')} at the next run`)
  for (const id of ids('needs_image')) out.push(`${id} needs a new image: b to build it`)
  const removed = ids('removed')
  if (removed.length > 0) out.push(`removed ${removed.join(', ')} (nothing is uninstalled)`)
  if (out.length === 0) out.push('nothing changed')
  return out
}

export const TOOLCHAINS_HINT = 'j/k move · space toggles · enter saves · b new image · esc cancels'
export const NO_TOOLCHAINS_ANSWER = "the server's toolchains answer was incomplete"

/** The catalog's ids, in order: the ones the new project form accepts. */
export const CATALOG_IDS = ['go', 'zig', 'node', 'python', 'rust', 'c']

/** The form line `go, zig`: the ids in catalog order, or why one is refused (as `check_ids`). */
export function parseIds(text: string): { ids: string[] } | { error: string } {
  const got = text.split(/[, ]/).filter((s) => s !== '')
  for (const id of got) {
    if (!CATALOG_IDS.includes(id)) {
      return { error: `unknown toolchain "${id.slice(0, 40)}"; the known ones are ${CATALOG_IDS.join(', ')}` }
    }
  }
  return { ids: CATALOG_IDS.filter((id) => got.includes(id)) }
}
