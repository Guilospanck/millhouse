import { cleanToken } from './token'
import type { HistoryEntry, ProjectEntry, Ticket, TokenStored } from './types'

/** The kind a ticket is blocked with when it needs the owner's GitHub token. */
export const GITHUB_TOKEN_KIND = 'github_token'
const LINK_PREFIX = 'https://github.com/'

/** The steps; 2-4 match the terminal app (src/tui/token_box.rs), step 1 points at the button. */
export function steps(ownerRepo: string): string[] {
  return [
    "1. open GitHub's page with the button below (filled in: 30 days, Contents, Pull requests and Workflows read and write)",
    `2. under Repository access pick Only select repositories and choose ${ownerRepo}`,
    '3. create it and copy it',
    '4. paste it here and press enter',
  ]
}

export const title = (ownerRepo: string) => `GitHub token for ${ownerRepo}`
export const CHECKING = 'checking the token…'

/** `owner/repo` of a github.com URL, or null. */
export function ownerRepo(url: string | null | undefined): string | null {
  const m = /^(?:https:\/\/github\.com\/|git@github\.com:)([A-Za-z0-9][A-Za-z0-9-]*)\/([A-Za-z0-9._-]+?)(?:\.git)?$/.exec(url ?? '')
  return m ? `${m[1]}/${m[2]}` : null
}

/** The link, only when it is a GitHub URL. */
export function safeLink(link: string | undefined | null): string | null {
  return link && link.startsWith(LINK_PREFIX) ? link : null
}

/**
 * Why a blocked ticket is blocked, as the terminal app's `blocked_text` says it: the note of
 * the history entry that blocked it, without the "set status … → blocked: " head.
 */
export function blockedText(history: HistoryEntry[] | undefined): string {
  const h = history ?? []
  const first = (t: string) => t.split('\n')[0]
  const blocks = (e: HistoryEntry) =>
    (e.text.startsWith('set status ') && first(e.text).includes('→ blocked')) ||
    (e.actor === 'hand edit' &&
      e.text.startsWith('edited by hand: ') &&
      e.text.slice('edited by hand: '.length).split(';')[0].split(', ').includes('status'))
  const e = [...h].reverse().find(blocks) ?? h.at(-1)
  const r = e?.text ?? ''
  const i = first(r).indexOf('→ blocked')
  if (r.startsWith('set status ') && i >= 0) {
    const rest = r.slice(i + '→ blocked'.length)
    return (rest.startsWith(':') ? rest.slice(1) : rest).trim()
  }
  return r.trim()
}

/** Why the dialog opened, as the terminal app says it; `reason` is `blockedText` of the ticket. */
export function why(info: ProjectEntry['github_token'], reason: string | null | undefined): string {
  const d = info?.days_left
  if ((reason ?? '').startsWith('no GitHub token')) return 'no token is stored for this repo yet'
  if (d !== null && d !== undefined) {
    if (d <= 0) return 'the stored token has expired'
    if (d <= 7) return `the stored token expires in ${d} days`
  }
  return 'GitHub refused the stored token'
}

/** The text to send: whitespace and box-drawing characters dropped (a token has none), or null when empty. */
export function tokenToSend(field: string): string | null {
  const t = cleanToken(field)
  return t === '' ? null : t
}

/** What a stored token reports, as the terminal app flashes it. */
export function summary(r: TokenStored): string {
  const n = r.queued.length
  let text = n === 0 ? 'token stored' : n === 1 ? 'token stored · ticket queued' : `token stored · ${n} tickets queued`
  if (r.not_queued.length > 0) text += ` · ${r.not_queued.length} not queued`
  return text
}

/** An error's text for the dialog. The server never echoes the token; this also drops it if it did. */
export function errorText(e: unknown, token: string): string {
  const m = e instanceof Error ? e.message : 'the token could not be stored'
  const t = cleanToken(token)
  return t ? m.split(t).join('…') : m
}

/** The project's entry when it is on GitHub and has a token link (the shared part of both boxes). */
function githubEntry(p: ProjectEntry | undefined): ProjectEntry | null {
  return p && ownerRepo(p.repo_url) && p.github_token?.link ? p : null
}

/** `TokenBox::for_ticket`: a ticket blocked for its GitHub token, in a project that can hold one. */
export function tokenForTicket(t: Ticket, projects: ProjectEntry[]): ProjectEntry | null {
  if (t.status !== 'blocked' || t.blocked_kind !== GITHUB_TOKEN_KIND || !t.project) return null
  return githubEntry(projects.find((p) => p.name === t.project))
}

/** `TokenBox::for_project`: the project row's box, whatever the token's age. */
export function tokenForProject(p: ProjectEntry | undefined): boolean {
  return githubEntry(p) !== null
}

/** `token_project`: the box for the project is wanted (no token, or one about to expire). */
export function tokenNeededOnProject(p: ProjectEntry | undefined): boolean {
  if (!githubEntry(p)) return false
  const d = p?.github_token?.days_left
  return d === null || d === undefined || d <= 7
}

/** Why the box opened from a project row. */
export function projectWhy(info: ProjectEntry['github_token']): string {
  const d = info?.days_left
  if (d === null || d === undefined) return 'no token is stored for this repo yet'
  if (d <= 0) return 'the stored token has expired'
  if (d <= 7) return `the stored token expires in ${d} days`
  return `token stored ${30 - d} days ago, expires in ${d} days`
}

/**
 * Copy `text` with the clipboard API; when that is missing or refused, `select` is called so
 * the text can be copied by hand. True when it was copied.
 */
export async function copyText(
  text: string,
  clip: { writeText(t: string): Promise<void> } | undefined,
  select: () => void,
): Promise<boolean> {
  try {
    if (!clip) throw new Error('no clipboard')
    await clip.writeText(text)
    return true
  } catch {
    select()
    return false
  }
}
