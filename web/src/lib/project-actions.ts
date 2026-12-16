import type { ProjectEntry, RemovalPreview, RemovalStepName, SandboxSync } from './types'

/** Control characters removed, trimmed (`clean` in src/tui/actions.rs). */
export function clean(s: string): string {
  // eslint-disable-next-line no-control-regex
  return s.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trim()
}

export type RemoveState = { kind: 'asking' } | { kind: 'removing' } | { kind: 'failed'; message: string }

export interface RemoveBox {
  project: string
  code: string
  deletes: string[]
  keeps: string[]
  unfinished: string | null
  typed: string
  wrong: boolean
  state: RemoveState
}

/** The string entries of a list; anything else (or a non-list) counts as absent. */
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [])

/** The box for a removal preview; null without the project or the confirm code. */
export function removeBox(p: Partial<RemovalPreview>): RemoveBox | null {
  if (!p.project || !p.confirm_code) return null
  return {
    project: p.project,
    code: p.confirm_code,
    deletes: strings(p.deletes).map(clean),
    keeps: strings(p.keeps).map(clean),
    unfinished: typeof p.unfinished === 'string' ? clean(p.unfinished) : null,
    typed: '',
    wrong: false,
    state: { kind: 'asking' },
  }
}

/** The most characters the typed name holds. */
export const MAX_TYPED = 100

/** The exact project name confirms; anything else marks the box wrong. */
export function confirmRemove(b: RemoveBox): RemoveBox | 'confirm' {
  return b.typed === b.project ? 'confirm' : { ...b, wrong: true }
}

export const REMOVAL_STEPS: [RemovalStepName, string][] = [
  ['stop_runs', 'stopping agents'],
  ['sandbox', 'deleting the sandbox'],
  ['secret', 'removing the token secret'],
  ['files', 'deleting files'],
]

/** The steps with their marks: done, the current one, not yet. */
export function removalProgress(entry: ProjectEntry | undefined): { label: string; mark: '✓' | '…' | ' ' }[] {
  const at = entry?.removing?.step ?? 'stop_runs'
  const now = Math.max(0, REMOVAL_STEPS.findIndex(([n]) => n === at))
  return REMOVAL_STEPS.map(([, label], i) => ({ label, mark: i < now ? '✓' : i === now ? '…' : ' ' }))
}

/** The project the board shows after `removed` is gone (`finish_remove`). */
export function afterRemoval(names: string[], removed: string, current: string | null): string | null {
  if (current !== removed) return current
  const i = names.indexOf(removed)
  if (i < 0) return null
  return names[i + 1] ?? (i > 0 ? names[i - 1] : null)
}

export const removePrompt = (p: string) => `type ${p} to remove it:`
/** The key line while asking: `enter removes` shows once the name is typed. */
export const removeHint = (project: string, typed: string) =>
  typed === project ? 'enter removes · esc cancels' : "type the project's name · esc cancels"
export const REMOVING_HINT = 'esc closes; the removal goes on'
export const DELETES = 'deletes:'
export const KEEPS = 'keeps:'
export const NO_PROJECT = 'no project selected'
export const NO_TICKET = 'no ticket selected'
export const PREVIEW_INCOMPLETE = "the server's preview was incomplete"

export const refreshing = (p: string) => `Refreshing the Claude setup in ${p}'s sandboxes...`

/** What a refresh reports: the flash, and the first agent-setup failure. */
export function refreshSummary(rows: SandboxSync[]): { flash: string; failed: string | null } {
  const msgs = rows.map((r) => clean(r.message ?? '')).filter((m) => m !== '')
  const first = rows.length > 0 ? clean(rows[0].message ?? '') : ''
  return {
    flash: first || `${rows.length} sandboxes refreshed`,
    failed: msgs.find((m) => m.startsWith('runner: agent setup:')) ?? null,
  }
}

export const PLAYBOOK_SAVED = 'playbook saved'
export const PLAYBOOK_UNCHANGED = 'playbook unchanged'
export const PLAYBOOK_NOT_SAVED = 'playbook not saved'

/** Shown in the steps column while the playbook file is broken (the PlaybookC look). */
export const PLAYBOOK_STEPS_LATER = 'shown again once the playbook is saved'

/** Whether a box may take the place of the overlay: an open playbook with edits asks first. */
export function mayReplaceOverlay(kind: string | null, dirty: boolean, ask: () => boolean): boolean {
  return kind !== 'playbook' || !dirty || ask()
}
