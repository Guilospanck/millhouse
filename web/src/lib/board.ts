import type {
  BrokenEntry,
  Priority,
  RunnerStatus,
  Status,
  Ticket,
  TicketEntry,
  TicketPatch,
} from './types'

export const STATUSES: Status[] = ['backlog', 'queued', 'working', 'needs_you', 'in_review', 'blocked', 'done']

export const STATUS_LABELS: Record<Status, string> = {
  backlog: 'Backlog',
  queued: 'Queued',
  working: 'Working',
  needs_you: 'Needs you',
  in_review: 'In review',
  blocked: 'Blocked',
  done: 'Done',
}

/**
 * The board's lanes, as the terminal app draws them (src/tui/view/board.rs `LANES`, `lane_of`
 * in src/tui/actions/moves.rs): blocked cards wait for the owner too, so they share the needs
 * you lane. `status` is what a card dropped on the lane would take.
 */
export const LANES: { status: Status; label: string; has: Status[] }[] = [
  { status: 'needs_you', label: 'needs you', has: ['needs_you', 'blocked'] },
  { status: 'working', label: 'working', has: ['working'] },
  { status: 'queued', label: 'queued', has: ['queued'] },
  { status: 'in_review', label: 'in review', has: ['in_review'] },
  { status: 'backlog', label: 'backlog', has: ['backlog'] },
  { status: 'done', label: 'done', has: ['done'] },
]

/** The lane a status is drawn in (`lane_of`). */
export function laneOf(s: Status): number {
  return LANES.findIndex((l) => l.has.includes(s))
}

/** The cards of each lane, in lane order. */
export function laneCards(groups: Record<Status, Ticket[]>): Ticket[][] {
  return LANES.map((l) => l.has.flatMap((s) => groups[s]))
}

const PRIORITY_RANK: Record<Priority, number> = { urgent: 0, high: 1, normal: 2, low: 3 }

function compare(a: Ticket, b: Ticket): number {
  const byPriority = PRIORITY_RANK[a.priority] - PRIORITY_RANK[b.priority]
  if (byPriority !== 0) return byPriority
  return a.id.localeCompare(b.id, undefined, { numeric: true })
}

/** Tickets per status, each column ordered urgent to low, then by id. Broken entries are left out. */
export function groupByStatus(entries: TicketEntry[]): Record<Status, Ticket[]> {
  const groups = Object.fromEntries(STATUSES.map((s) => [s, [] as Ticket[]])) as Record<
    Status,
    Ticket[]
  >
  for (const e of entries) {
    if (e.kind === 'ok') groups[e.ticket.status]?.push(e.ticket)
  }
  for (const s of STATUSES) groups[s].sort(compare)
  return groups
}

export function brokenEntries(entries: TicketEntry[]): BrokenEntry[] {
  return entries.filter((e): e is BrokenEntry => e.kind === 'broken')
}

/** The flag of a ticket that cannot be queued: its project is not registered, or fields are missing. */
export function flagLabel(problems: string[]): string {
  return problems.some((p) => p.startsWith('needs a project')) ? 'needs a project' : 'needs fields'
}

/** Comma-separated tag input to a list: trimmed, empties dropped, duplicates removed, order kept. */
export function parseTags(input: string): string[] {
  const out: string[] = []
  for (const part of input.split(',')) {
    const tag = part.trim()
    if (tag && !out.includes(tag)) out.push(tag)
  }
  return out
}

/** Whether leaving a form needs the user's confirmation: only when it holds unsaved changes. */
export function shouldConfirmDiscard(dirty: boolean): boolean {
  return dirty
}

/** True when it is fine to drop the form: nothing unsaved, or the user agreed. */
export function confirmDiscard(
  dirty: boolean,
  ask: (message: string) => boolean = (m) => window.confirm(m),
): boolean {
  return !shouldConfirmDiscard(dirty) || ask('Discard unsaved changes?')
}

/** The drawer's editable fields, as the form holds them. */
export interface FormFields {
  title: string
  project: string
  tags: string
  priority: Priority
  description: string
}

/**
 * The status picker's choice after the ticket prop changed: the ticket's own status when
 * another ticket opened or its status changed; otherwise the choice made and not yet applied.
 */
export function nextStatusChoice(
  prev: { id: string; status: Status },
  t: { id: string; status: Status },
  choice: Status,
): Status {
  return t.id !== prev.id || t.status !== prev.status ? t.status : choice
}

export function formFromTicket(t: Ticket): FormFields {
  return {
    title: t.title ?? '',
    project: t.project ?? '',
    tags: t.tags.join(', '),
    priority: t.priority,
    description: t.description,
  }
}

/**
 * The fields where `form` differs from `baseline` (the form as last filled from a server
 * copy): only those are sent, so a save never reverts a field the user did not touch.
 */
export function formPatch(form: FormFields, baseline: FormFields): TicketPatch {
  const p: TicketPatch = {}
  if (form.title !== baseline.title) p.title = form.title
  if (form.project !== baseline.project) p.project = form.project
  const tags = parseTags(form.tags)
  if (tags.join('\n') !== parseTags(baseline.tags).join('\n')) p.tags = tags
  if (form.priority !== baseline.priority) p.priority = form.priority
  if (form.description !== baseline.description) p.description = form.description
  return p
}

const PATCH_FIELDS: Record<keyof TicketPatch, keyof FormFields> = {
  title: 'title',
  project: 'project',
  tags: 'tags',
  priority: 'priority',
  description: 'description',
}

/**
 * A newer server copy `t` arrived while the form has edits: fields the user edited keep
 * the user's value, every other field takes the new value. The new baseline is `t`.
 */
export function mergeForm(
  form: FormFields,
  baseline: FormFields,
  t: Ticket,
): { form: FormFields; baseline: FormFields } {
  const next = formFromTicket(t)
  const merged: FormFields = { ...next }
  for (const k of Object.keys(formPatch(form, baseline)) as (keyof TicketPatch)[]) {
    const f = PATCH_FIELDS[k]
    ;(merged as unknown as Record<string, string>)[f] = form[f]
  }
  return { form: merged, baseline: next }
}

const EXTENSIONS: Record<string, string> = {
  'image/png': 'png',
  'image/jpeg': 'jpg',
  'image/gif': 'gif',
  'image/webp': 'webp',
  'image/avif': 'avif',
  'image/bmp': 'bmp',
  'image/tiff': 'tiff',
  'image/heic': 'heic',
  'text/plain': 'txt',
  'text/html': 'html',
  'application/pdf': 'pdf',
  'application/json': 'json',
}

/** File extension for a media type; `bin` when unknown. */
export function extensionFor(mediaType: string): string {
  const essence = mediaType.split(';')[0].trim().toLowerCase()
  return EXTENSIONS[essence] ?? 'bin'
}

/** `pasted-YYYYMMDD-HHMMSS-mmm.<ext>` (UTC) for a file pasted from the clipboard. */
export function pastedName(mediaType: string, at: Date): string {
  const p = (n: number, w = 2) => String(n).padStart(w, '0')
  const day = `${at.getUTCFullYear()}${p(at.getUTCMonth() + 1)}${p(at.getUTCDate())}`
  const time = `${p(at.getUTCHours())}${p(at.getUTCMinutes())}${p(at.getUTCSeconds())}`
  return `pasted-${day}-${time}-${p(at.getUTCMilliseconds(), 3)}.${extensionFor(mediaType)}`
}

/** `a.png` → `a-1.png`: the suffix goes before the last extension. */
export function withSuffix(name: string, n: number): string {
  const dot = name.lastIndexOf('.')
  return dot > 0 ? `${name.slice(0, dot)}-${n}${name.slice(dot)}` : `${name}-${n}`
}

/** The server's 400 for a name the ticket already uses. */
export function isDuplicateNameError(message: string): boolean {
  return /already has (an attachment|a file) named/.test(message)
}

/** Upload under `name`; on a duplicate-name error retry once as `withSuffix(name, 1)`. */
export async function uploadWithRetry<T>(send: (name: string) => Promise<T>, name: string): Promise<T> {
  try {
    return await send(name)
  } catch (e) {
    if (!(e instanceof Error) || !isDuplicateNameError(e.message)) throw e
    return send(withSuffix(name, 1))
  }
}

/** The banner shown while the runner is off; null when it runs or its status is not known yet. */
export function runnerBanner(status: RunnerStatus | null): string | null {
  if (!status) return null
  const parts: string[] = []
  if (!status.running) parts.push(`Runner off: ${status.reason ?? 'unknown'} — run: millhouse setup`)
  for (const p of status.paused ?? []) {
    parts.push(`Claude usage limit reached (${p.context}); paused until ${clock(p.until)}`)
  }
  return parts.length ? parts.join('; ') : null
}

/** Local `HH:MM` (24 h) of an RFC 3339 timestamp. */
function clock(iso: string): string {
  const d = new Date(iso)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

/** The current playbook step of a ticket, e.g. `cargo test · 6/7 · try 2`; null when not listed. */
export function stepLine(status: RunnerStatus | null, id: string): string | null {
  const t = status?.tickets?.find((x) => x.id === id)
  if (!t) return null
  if (t.waiting_until) return `waiting for Claude limit until ${clock(t.waiting_until)}`
  const spend = t.spent_usd && t.spent_usd > 0 ? ` · ~$${t.spent_usd.toFixed(2)}` : ''
  return `${t.step} · ${t.index}/${t.total}${t.attempt > 1 ? ` · try ${t.attempt}` : ''}${spend}`
}

/** The step line's tooltip: a line with a spend amount gets the R9 estimate note. */
export function stepTitle(line: string | null): string | undefined {
  return line?.includes('~$') ? 'Claude usage is an estimate' : undefined
}

/** The pull request link, only when it is an https URL (a hand-edited file could hold `javascript:`). */
export function safePrUrl(url?: string): string | null {
  return url && url.startsWith('https://') ? url : null
}
