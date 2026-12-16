import { clean } from './project-actions'
import type { ContextSummary, ContextsInfo } from './types'

/** The one-line explanation of a context (`TITLE_NOTE` in src/tui/contexts_box.rs). */
export const CONTEXTS_NOTE = 'shared settings for a group of projects'
/** The two lines under the details (`APPLIES_NOW`, `APPLIES_KEEP`). */
export const APPLIES_NOW = 'Changes apply to work that starts after you save.'
export const APPLIES_KEEP = 'Projects that already have a sandbox keep their old one.'

export const CONTEXT_UNCHANGED = 'context unchanged'
export const CONTEXT_NOT_SAVED = 'context not saved'
export const CONTEXT_SAVED = (name: string) => `context ${name} saved: live at once, for the next run`
export const CONTEXT_ADDED = (name: string) => `context ${name} added: live at once`
export const CONTEXT_REMOVED = (name: string) => `context ${name} removed`

/** The settings edited in place, in order (`FIELDS` in src/tui/contexts_box.rs). */
export const FIELDS = [
  { key: 'repo_url_template', label: 'code from', help: 'a clone URL with {project} in it' },
  { key: 'image', label: 'agent runs in', help: 'the sandbox image' },
  { key: 'providers', label: 'agent login', help: 'comma separated, at least one' },
  { key: 'toolchains', label: 'languages', help: "comma separated; empty for osh's defaults" },
  { key: 'stage_max_secs', label: 'time limit', help: 'whole seconds per step; empty for no limit' },
] as const

const list = (v: string[], none: string) => (v.length === 0 ? none : v.map(clean).join(', '))

/** How the details show setting `i` of FIELDS (`Row::shown`). */
export function shown(r: ContextSummary, i: number): string {
  switch (i) {
    case 0: return clean(r.repo_url_template)
    case 1: return clean(r.image)
    case 2: return list(r.providers, 'none')
    case 3: return list(r.toolchains, "osh's defaults")
    default: return r.stage_max_secs === null ? 'none' : `${r.stage_max_secs} s per step`
  }
}

/** The text setting `i` starts from when edited (`Row::input_text`). */
export function inputText(r: ContextSummary, i: number): string {
  switch (i) {
    case 0: return r.repo_url_template
    case 1: return r.image
    case 2: return r.providers.join(', ')
    case 3: return r.toolchains.join(', ')
    default: return r.stage_max_secs === null ? '' : String(r.stage_max_secs)
  }
}

/** The list's words for the projects using a context (`Row::used_short`). */
export function usedShort(r: ContextSummary): string {
  const n = r.projects.length
  return n === 0 ? '(no project)' : n === 1 ? 'used by: 1 project' : `used by: ${n} projects`
}

/** The project names, as the details say them (`Row::used_by`). */
export const usedBy = (r: ContextSummary) => (r.projects.length === 0 ? '(no project)' : r.projects.map(clean).join(', '))

/** The value to send for what was typed in setting `i`, or what is wrong with it (`field_value`). */
export function fieldValue(i: number, typed: string): { value: string | string[] | number | null } | { error: string } {
  const t = typed.trim()
  const items = t.split(',').map((x) => x.trim()).filter((x) => x !== '')
  if (i <= 1) return { value: t }
  if (i <= 3) return { value: items }
  if (t === '' || t === 'none') return { value: null }
  return /^\d+$/.test(t) ? { value: Number(t) } : { error: 'a whole number of seconds, or empty for no limit' }
}

/** Whether `x` removes `r`: not the only context, not one a project uses. */
export const canRemove = (info: ContextsInfo | null, r: ContextSummary | undefined) =>
  (info?.details?.length ?? 0) >= 2 && r !== undefined && r.projects.length === 0

/** The key line for the state the view is in: only keys that work (`hint`). */
export function contextsHint(o: { details: boolean; rows: number; canAdd: boolean; canRemove: boolean }): string {
  const h: string[] = []
  if (o.details) {
    h.push('j/k move', 'enter edits', 'e edit as text')
    if (o.canRemove) h.push('x remove')
    h.push('esc back')
  } else {
    if (o.rows >= 2) h.push('j/k move')
    if (o.rows > 0) h.push('enter opens', 'e edit as text')
    if (o.canAdd) h.push('a add')
    if (o.canRemove) h.push('x remove')
    h.push('esc closes')
  }
  return h.join(' · ')
}

/** The question before a removal. */
export const removeQuestion = (name: string) => `remove [contexts.${name}] from config.toml?`
