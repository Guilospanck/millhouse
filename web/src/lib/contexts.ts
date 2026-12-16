import { clean } from './project-actions'
import type { ContextSummary } from './types'

/** The key line while viewing (`HINT` in src/tui/contexts_box.rs). */
export const CONTEXTS_HINT = 'j/k move · e edit · a add · x remove · esc closes'

export const CONTEXT_UNCHANGED = 'context unchanged'
export const CONTEXT_NOT_SAVED = 'context not saved'
export const CONTEXT_SAVED = (name: string) => `context ${name} saved: live at once, for the next run`
export const CONTEXT_ADDED = (name: string) => `context ${name} added: live at once`
export const CONTEXT_REMOVED = (name: string) => `context ${name} removed`

/** The settings of a context, one per line (`detail_lines` in src/tui/contexts_box.rs). */
export function detailLines(r: ContextSummary): string[] {
  const list = (v: string[], none: string) => (v.length === 0 ? none : v.join(', '))
  return [
    `clone URL: ${clean(r.repo_url_template)}`,
    `image: ${clean(r.image)}`,
    `providers: ${list(r.providers.map(clean), 'none')}`,
    `toolchains: ${list(r.toolchains.map(clean), "osh's defaults")}`,
    `stage limit: ${r.stage_max_secs === null ? 'none' : `${r.stage_max_secs} s`}`,
    r.projects.length === 0 ? 'used by: no project' : `used by: ${r.projects.map(clean).join(', ')}`,
  ]
}

/** Why `r` cannot be removed now (a project uses it); null when it can. */
export function removeBlock(r: ContextSummary): string | null {
  if (r.projects.length === 0) return null
  return `[contexts.${r.name}] is used by ${r.projects.join(', ')}: move or remove them first`
}

/** The question before a removal. */
export const removeQuestion = (name: string) => `remove [contexts.${name}] from config.toml?`
