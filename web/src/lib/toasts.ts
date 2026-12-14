import { blockedText } from './token-box'
import type { ProjectEntry, RunnerStatus, Summary, Ticket, TokenHealth } from './types'

/** Most toasts shown at once; the rest wait in the queue. */
export const SHOW = 3
/** How long a toast stays once it is shown (ms). */
export const LIFE = 6000
/** A ticket this page changed this recently raises no toast (ms). */
export const OWN = 5000
/** Days left at which a token's expiry is announced. */
export const WARN_DAYS = 7
/** A flash is under this old (ms). */
export const FLASH_LIFE = 5000

export type ToastKind = 'needs_you' | 'blocked' | 'in_review' | 'done' | 'token_expiring' | 'claude_token' | 'removed'
export type ToastTarget = { ticket: string } | { project: string } | { computer: string; ticket: string } | { claudeToken: string }
export interface Toast {
  kind: ToastKind
  text: string
  target: ToastTarget
}

function ticketToast(t: Ticket, before: Map<string, Ticket['status']>): Toast | null {
  const was = before.get(t.id)
  if (was === undefined || was === t.status) return null
  const title = t.title ?? t.id
  const target = { ticket: t.id }
  switch (t.status) {
    case 'needs_you':
      return { kind: 'needs_you', text: `${t.id} needs you: ${title}`, target }
    case 'blocked':
      return { kind: 'blocked', text: `${t.id} blocked: ${blockedText(t.history) || 'no reason given'}`, target }
    case 'in_review':
      return { kind: 'in_review', text: `${t.id} in review: ${title}`, target }
    case 'done':
      return { kind: 'done', text: `${t.id} done: ${title}`, target }
    default:
      return null
  }
}

const statuses = (old: Ticket[]) => new Map(old.map((t) => [t.id, t.status]))

/** One toast per ticket in both lists whose status changed into needs you, blocked, in review or done, minus tickets in `touched` within `OWN` of `now`. */
export function unownedChanges(old: Ticket[], next: Ticket[], touched: Map<string, number>, now: number): Toast[] {
  const before = statuses(old)
  return next
    .filter((t) => {
      const at = touched.get(t.id)
      return at === undefined || now - at >= OWN
    })
    .flatMap((t) => ticketToast(t, before) ?? [])
}

/**
 * One toast for each agent of a computer other than `board` that needs you in `next` and was
 * listed with another status in `old`. A computer that was not on (this Mac or connected) in
 * `old` gives none: a first load or a reconnect is no news (`overview_changes`).
 */
export function overviewChanges(old: Summary[], next: Summary[], board: string): Toast[] {
  const on = (s: Summary) => s.state === 'local' || s.state === 'connected'
  return next
    .filter((s) => s.name !== board)
    .flatMap((s) => {
      const was = old.find((o) => o.name === s.name)
      if (!was || !on(was)) return []
      return s.agents
        .filter((a) => a.status === 'needs_you' && was.agents.some((b) => b.ticket === a.ticket && b.status !== 'needs_you'))
        .map((a): Toast => ({
          kind: 'needs_you',
          text: `${s.name} › ${a.ticket} needs you: ${a.title === '' ? a.ticket : a.title}`,
          target: { computer: s.name, ticket: a.ticket },
        }))
    })
}

const askedKey = (computer: string, ticket: string) => JSON.stringify([computer, ticket])

/** Keeps the questions board `computer` toasted (`asked_toasted`), so the overview does not toast them again after a switch. */
export function noteBoardAsked(asked: Set<string>, computer: string, toasts: Toast[]): void {
  for (const t of toasts) {
    if (t.kind === 'needs_you' && 'ticket' in t.target && !('computer' in t.target)) asked.add(askedKey(computer, t.target.ticket))
  }
}

/**
 * The overview's toasts without the questions a board toasted already (`note_overview`).
 * A question is forgotten once `next` has it not asking (and its computer is not the board's),
 * so a later ask toasts again.
 */
export function notToastedAgain(toasts: Toast[], asked: Set<string>, next: Summary[], board: string): Toast[] {
  const out = toasts.filter((t) => !('computer' in t.target && asked.has(askedKey(t.target.computer, t.target.ticket))))
  for (const k of [...asked]) {
    const [computer, ticket] = JSON.parse(k) as [string, string]
    const asking = next.some((s) => s.name === computer && s.agents.some((a) => a.ticket === ticket && a.status === 'needs_you'))
    if (computer !== board && !asking) asked.delete(k)
  }
  return out
}

/** How a token with `days` days left is worded. */
export function expiryPhrase(days: number): string {
  if (days <= 0) return 'expired'
  return days === 1 ? 'expires in 1 day' : `expires in ${days} days`
}

/** A toast for each project whose token has `WARN_DAYS` days or fewer left, once per project. */
export function tokenWarnings(projects: ProjectEntry[], warned: Set<string>): Toast[] {
  const out: Toast[] = []
  for (const p of projects) {
    const days = p.github_token?.days_left
    if (days === null || days === undefined || days > WARN_DAYS) continue
    if (warned.has(p.name)) continue
    warned.add(p.name)
    out.push({ kind: 'token_expiring', text: `GitHub token for ${p.name} ${expiryPhrase(days)}`, target: { project: p.name } })
  }
  return out
}

/** Whether a provider's token health is warned of: bad, or `warn` (from bad until ok; a server without the field warns of bad only) (`claude_token_warns`). */
export function claudeTokenWarns(h: TokenHealth | undefined): boolean {
  return h?.state === 'bad' || h?.warn === true
}

/**
 * A toast for each Claude provider of the runner's status whose token the last check found
 * not accepted, once each time its warning starts (`warned` keeps the providers warned of
 * and told), not again for an unknown result between.
 */
export function claudeTokenWarnings(status: RunnerStatus | null, warned: Set<string>): Toast[] {
  const tokens = status?.claude_tokens
  if (!tokens) return []
  for (const p of [...warned]) if (!claudeTokenWarns(tokens[p])) warned.delete(p)
  const out: Toast[] = []
  for (const [name, h] of Object.entries(tokens)) {
    if (h.state !== 'bad' || warned.has(name)) continue
    warned.add(name)
    out.push({ kind: 'claude_token', text: `Claude token for agents is not accepted: ${h.reason}`, target: { claudeToken: name } })
  }
  return out
}

export function removedToast(name: string): Toast {
  return { kind: 'removed', text: `removed ${name}`, target: { project: name } }
}

/** Toasts with at most `SHOW` shown; each starts its `LIFE` when it starts to show. */
export class ToastQueue {
  private items: [Toast, number | null][] = []

  push(t: Toast, now: number): void {
    this.items.push([t, null])
    this.tick(now)
  }

  tick(now: number): void {
    this.items = this.items.filter(([, at]) => at === null || now - at < LIFE)
    let free = SHOW - this.items.filter(([, at]) => at !== null).length
    for (const it of this.items) {
      if (free <= 0) break
      if (it[1] === null) {
        it[1] = now
        free--
      }
    }
  }

  /** The toasts on screen, newest first. */
  shown(now: number): Toast[] {
    return this.items
      .filter(([, at]) => at !== null && now - at < LIFE)
      .map(([t]) => t)
      .reverse()
  }

  clear(): void {
    this.items = []
  }

  /** Remove the `i`th of `shown`. */
  remove(i: number): void {
    const started: number[] = []
    for (let n = this.items.length - 1; n >= 0; n--) if (this.items[n][1] !== null) started.push(n)
    const n = started[i]
    if (n !== undefined) this.items.splice(n, 1)
  }
}

/** True only when the page is not in front and the owner granted permission. */
export function shouldNotify(inFront: boolean, permission: NotificationPermission | 'unsupported'): boolean {
  return !inFront && permission === 'granted'
}

/** Post each toast as a system notification when `shouldNotify`. */
export function announce(
  toasts: Toast[],
  inFront: boolean,
  permission: NotificationPermission | 'unsupported',
  post: (title: string, body: string) => void,
): void {
  if (!shouldNotify(inFront, permission)) return
  for (const t of toasts) post('millhouse', t.text)
}
