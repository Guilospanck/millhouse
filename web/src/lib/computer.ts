/**
 * Which computer's board the page shows. This computer is the server the page came from;
 * another computer of `computers.toml` is reached through this server's proxy:
 * `/api/x` becomes `/api/computers/<name>/proxy/x` and the terminal websocket
 * `/ws/terminal/<nonce>` becomes `/ws/computers/<name>/terminal/<nonce>`. The server
 * holds the other computer's token; the page only ever sends its own.
 *
 * The choice is remembered per browser (localStorage); without storage it lasts for this
 * page load.
 */
import type { Check, CheckStep, ComputerEntry, NewComputer } from './types'

/**
 * What the page calls this computer until the server says its name. The ellipsis cannot be
 * in a name of `computers.toml`, so no entry of the list can be taken for it.
 */
export const THIS_PLACEHOLDER = 'this - …'
let here = THIS_PLACEHOLDER

/**
 * The name of the computer the server runs on (`this - <user>/<os>`, as the server builds
 * it), or the placeholder before the first answer.
 */
export function thisComputer(): string {
  return here
}

/** Takes the name the server gave this computer; true when it changed what the page knew. */
export function setThisComputer(name: string): boolean {
  if (name === '' || name === here) return false
  here = name
  return true
}

const KEY = 'millhouse-computer'

function stored(): string | null {
  try {
    const v = globalThis.localStorage?.getItem(KEY)
    return v && v !== here ? v : null
  } catch {
    return null
  }
}

/** The computer shown: null is this computer. */
let current: string | null = stored()

export function currentComputer(): string | null {
  return current
}

/** Show `name`'s board from now on (null or this computer's name: this computer's) and remember it. */
export function chooseComputer(name: string | null): void {
  current = name === here ? null : name
  try {
    if (current === null) globalThis.localStorage?.removeItem(KEY)
    else globalThis.localStorage?.setItem(KEY, current)
  } catch {
    // no storage: the choice lasts for this page load
  }
}

/** The routes that always belong to this server: the list of computers, adding and removing one, the overview. */
function local(path: string): boolean {
  if (path === '/api/overview' || path.startsWith('/api/overview/')) return true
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
  if (saved) return c.ok ? 'saved' : 'saved, although the check failed'
  return 'not saved: the check failed'
}

/** A new computer's name as the server takes it (see `new_name_ok` in src/computers/file.rs). */
export function nameOk(name: string): boolean {
  const n = name.trim()
  return /^[A-Za-z0-9][A-Za-z0-9 ._-]{0,63}$/.test(n) && n.toLowerCase() !== here.toLowerCase()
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
 * Whether the page goes back to this computer after the list came: only when the file was read
 * and the computer shown is really gone from it. A file that cannot be read now (a
 * half-saved hand edit) keeps the choice; the list shows its error.
 */
export function leaveShown(list: ComputerEntry[], shown: string): boolean {
  if (shown === here || list.length === 0 || list[0].computers_error) return false
  return !list.some((c) => c.name === shown)
}

/**
 * The ssh setup guide the add form shows on `ctrl-g`: the terminal app's lines
 * (`SSH_GUIDE` in src/computers/guide.rs; a test holds them equal). `## ` starts a heading.
 */
export const SSH_GUIDE: string[] = [
  '## On the other computer (the one you add)',
  '1. Make sure Remote Login is on (it is off by default on a Mac): System Settings > General > Sharing > Remote Login. Check with `sudo systemsetup -getremotelogin`.',
  '   On Linux, install and start the ssh server instead:',
  '   Debian or Ubuntu: `sudo apt install -y openssh-server`',
  '      then `sudo systemctl enable --now ssh`',
  '   Fedora: `sudo dnf install -y openssh-server`',
  '      then `sudo systemctl enable --now sshd`',
  '   Arch: `sudo pacman -S --needed openssh`',
  '      then `sudo systemctl enable --now sshd`',
  '2. Note its user and address: `whoami` and `hostname` (for example me and mini.local).',
  '3. Install millhouse there, then run `millhouse serve --detach` once: it makes the server token and starts the server.',
  '4. Install claude and osh there too, so its agents can run.',
  '## On this computer',
  '5. Make a key if you have none: `ssh-keygen -t ed25519`',
  "6. Copy it over (asks the other computer's password once): `ssh-copy-id me@mini.local`",
  '7. Keep it in the ssh agent: `ssh-add --apple-use-keychain ~/.ssh/id_ed25519`',
  '8. Test: `ssh me@mini.local true` must finish without asking anything.',
  '## Then, in this form',
  '9. name: any short name (mini). ssh: me@mini.local, or a Host of ~/.ssh/config.',
  '10. A program ssh cannot find there: give the path that `command -v <program>` prints on that computer.',
  'Not on the same network? Use an address both computers reach, for example a Tailscale name.',
]

/** Whether `e` is the guide's key: `ctrl-g` alone (not ⌘, not alt). */
export function isGuideKey(e: { key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean }): boolean {
  return e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === 'g'
}
