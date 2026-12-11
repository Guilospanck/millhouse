/**
 * Which computer's board the page shows. This Mac is the server the page came from;
 * another computer of `computers.toml` is reached through this server's proxy:
 * `/api/x` becomes `/api/computers/<name>/proxy/x` and the terminal websocket
 * `/ws/terminal/<nonce>` becomes `/ws/computers/<name>/terminal/<nonce>`. The server
 * holds the other computer's token; the page only ever sends its own.
 *
 * The choice is remembered per browser (localStorage); without storage it lasts for this
 * page load.
 */
import type { Check, CheckStep, ComputerEntry, NewComputer } from './types'

export const THIS_MAC = 'this Mac'
const KEY = 'millhouse-computer'

function stored(): string | null {
  try {
    const v = globalThis.localStorage?.getItem(KEY)
    return v && v !== THIS_MAC ? v : null
  } catch {
    return null
  }
}

/** The computer shown: null is this Mac. */
let current: string | null = stored()

export function currentComputer(): string | null {
  return current
}

/** Show `name`'s board from now on (null or `this Mac`: this computer's) and remember it. */
export function chooseComputer(name: string | null): void {
  current = name === THIS_MAC ? null : name
  try {
    if (current === null) globalThis.localStorage?.removeItem(KEY)
    else globalThis.localStorage?.setItem(KEY, current)
  } catch {
    // no storage: the choice lasts for this page load
  }
}

/** The routes that always belong to this server: the list of computers, adding and removing one. */
function local(path: string): boolean {
  return path === '/api/computers' || path.startsWith('/api/computers/') || path.startsWith('/api/computers?')
}

/** `path` (an `/api/...` path of this board) for the computer shown. */
export function apiPath(path: string, computer: string | null = current): string {
  if (computer === null || local(path) || !path.startsWith('/api/')) return path
  return `/api/computers/${encodeURIComponent(computer)}/proxy/${path.slice('/api/'.length)}`
}

/** A terminal path as a server hands it out: `/ws/terminal/<nonce>`, the nonce a plain word. */
const TERMINAL_PATH = /^\/ws\/terminal\/([A-Za-z0-9_-]{1,128})$/

/**
 * The websocket path for the computer shown, built from our own base path and the nonce
 * only. Anything else the server (or another computer through it) answers is refused, so
 * the page never opens a socket to a path or host a remote chose.
 */
export function wsPath(path: string, computer: string | null = current): string {
  const m = TERMINAL_PATH.exec(path)
  if (!m) throw new Error('the server answered an unexpected terminal path')
  const nonce = m[1]
  if (computer === null) return `/ws/terminal/${nonce}`
  return `/ws/computers/${encodeURIComponent(computer)}/terminal/${nonce}`
}

/** The line a check step shows: a mark, then its text. */
export function stepLine(s: CheckStep): string {
  const mark = s.ok === true ? '✓' : s.ok === false ? '✗' : '·'
  return `${mark} ${s.text}`
}

/** What the add form says after the check. */
export function checkSummary(c: Check, saved: boolean): string {
  if (saved) return c.ok ? 'The check passed; the computer is saved.' : 'Saved, although the check failed.'
  return 'The check failed, so nothing was saved. Fix it on that computer and try again, or save it anyway.'
}

/** A new computer's name as the server takes it (see `new_name_ok` in src/computers/file.rs). */
export function nameOk(name: string): boolean {
  const n = name.trim()
  return /^[A-Za-z0-9][A-Za-z0-9 ._-]{0,63}$/.test(n) && n.toLowerCase() !== THIS_MAC.toLowerCase()
}

/** An ssh target as the server takes it (`new_ssh_ok`): letters, digits and `. _ - @ : % [ ]`, not starting with `-`. */
export function sshOk(ssh: string): boolean {
  const s = ssh.trim()
  return s.length <= 255 && /^[A-Za-z0-9._@:%[\]][A-Za-z0-9._@:%[\]-]*$/.test(s)
}

/** The add request: empty program fields are left out (the defaults are used there). */
export function addBody(f: { name: string; ssh: string; millhouse: string; osh: string; claude: string }, anyway: boolean): NewComputer {
  const body: NewComputer = { name: f.name.trim(), ssh: f.ssh.trim() }
  for (const k of ['millhouse', 'osh', 'claude'] as const) {
    if (f[k].trim() !== '') body[k] = f[k].trim()
  }
  if (anyway) body.anyway = true
  return body
}

/**
 * Whether the page goes back to this Mac after the list came: only when the file was read
 * and the computer shown is really gone from it. A file that cannot be read now (a
 * half-saved hand edit) keeps the choice; the list shows its error.
 */
export function leaveShown(list: ComputerEntry[], shown: string): boolean {
  if (shown === THIS_MAC || list.length === 0 || list[0].computers_error) return false
  return !list.some((c) => c.name === shown)
}
