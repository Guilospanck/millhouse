import type { ProjectEntry, TokenStored } from './types'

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

/** Why the dialog opened, from the project's token info and whether the ticket says none is stored. */
export function why(info: ProjectEntry['github_token'], reason: string | null | undefined): string {
  const d = info?.days_left
  if ((reason ?? '').startsWith('no GitHub token')) return 'no token is stored for this repo yet'
  if (d === null || d === undefined) return 'no token is stored for this repo yet'
  if (d <= 0) return 'the stored token has expired'
  if (d <= 7) return `the stored token expires in ${d} days`
  return 'GitHub refused the stored token'
}

/** The text to send: trimmed, or null when empty. */
export function tokenToSend(field: string): string | null {
  const t = field.trim()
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
  const t = token.trim()
  return t ? m.split(t).join('…') : m
}
