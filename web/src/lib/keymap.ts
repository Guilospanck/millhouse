import type { Dir, Part } from './board-nav'

/** The terminal app's `Action` names the web binds, plus the web-only `Close`. */
export type ActionName =
  | 'Move'
  | 'Lane'
  | 'Project'
  | 'NextTab'
  | 'FocusPart'
  | 'NextNeedsYou'
  | 'Open'
  | 'EnterSession'
  | 'LeaveSession'
  | 'NewTicket'
  | 'NewProject'
  | 'RefreshAgents'
  | 'RemoveProject'
  | 'Toolchains'
  | 'Contexts'
  | 'AddComputer'
  | 'MoveCard'
  | 'Edit'
  | 'EditPlaybook'
  | 'Queue'
  | 'Unqueue'
  | 'HandBack'
  | 'ToggleAskBefore'
  | 'OpenPr'
  | 'OpenRepo'
  | 'TokenDialog'
  | 'ClaudeToken'
  | 'Search'
  | 'Keys'
  | 'Jump'
  | 'Close'
  | 'Hide'
  | 'Zoom'

/** `part`: the part `Hide` hides or shows. */
export type WebAction = { name: ActionName; dir?: Dir; part?: Part }

export interface Binding {
  key: string
  action: WebAction
  /** Absent: every part. */
  parts?: Part[]
  /** Absent: every platform. */
  mac?: boolean
  /** Only inside the agent's session. */
  session?: true
  /** Only when `ctx.tokenNeeded`. */
  token?: true
}

const ALL_CARD_PARTS: Part[] = ['projects', 'board', 'drawer']

export const BINDINGS: Binding[] = [
  { key: 'j', action: { name: 'Move', dir: 'down' } },
  { key: 'ArrowDown', action: { name: 'Move', dir: 'down' } },
  { key: 'k', action: { name: 'Move', dir: 'up' } },
  { key: 'ArrowUp', action: { name: 'Move', dir: 'up' } },
  { key: 'h', action: { name: 'Lane', dir: 'left' }, parts: ['board'] },
  { key: 'ArrowLeft', action: { name: 'Lane', dir: 'left' }, parts: ['board'] },
  { key: 'l', action: { name: 'Lane', dir: 'right' }, parts: ['board'] },
  { key: 'ArrowRight', action: { name: 'Lane', dir: 'right' }, parts: ['board'] },
  { key: 'J', action: { name: 'Project', dir: 'down' } },
  { key: 'K', action: { name: 'Project', dir: 'up' } },
  { key: 'Tab', action: { name: 'NextTab' }, parts: ['agents'] },
  { key: 'Ctrl-h', action: { name: 'FocusPart', dir: 'left' }, mac: true },
  { key: 'Ctrl-j', action: { name: 'FocusPart', dir: 'down' }, mac: true },
  { key: 'Ctrl-k', action: { name: 'FocusPart', dir: 'up' }, mac: true },
  { key: 'Ctrl-l', action: { name: 'FocusPart', dir: 'right' }, mac: true },
  // Off macOS Ctrl-h/j/k/l belong to the browser, so the part focus uses Alt.
  { key: 'Alt-h', action: { name: 'FocusPart', dir: 'left' }, mac: false },
  { key: 'Alt-j', action: { name: 'FocusPart', dir: 'down' }, mac: false },
  { key: 'Alt-k', action: { name: 'FocusPart', dir: 'up' }, mac: false },
  { key: 'Alt-l', action: { name: 'FocusPart', dir: 'right' }, mac: false },
  { key: 'n', action: { name: 'NextNeedsYou' } },
  { key: 'Enter', action: { name: 'EnterSession' }, parts: ['agents'] },
  { key: 'Enter', action: { name: 'Open' }, parts: ['projects', 'board'] },
  { key: 'i', action: { name: 'EnterSession' }, parts: ['agents'] },
  { key: 'Ctrl-]', action: { name: 'LeaveSession' }, session: true },
  { key: 'N', action: { name: 'NewTicket' }, parts: ['board'] },
  { key: 'N', action: { name: 'NewProject' }, parts: ['projects'] },
  { key: 'R', action: { name: 'RefreshAgents' } },
  { key: 'D', action: { name: 'RemoveProject' }, parts: ['projects'] },
  { key: 'C', action: { name: 'AddComputer' }, parts: ['projects'] },
  { key: 'T', action: { name: 'Toolchains' }, parts: ['projects'] },
  { key: 'H', action: { name: 'MoveCard', dir: 'left' }, parts: ALL_CARD_PARTS },
  { key: 'L', action: { name: 'MoveCard', dir: 'right' }, parts: ALL_CARD_PARTS },
  { key: 'e', action: { name: 'EditPlaybook' }, parts: ['projects'] },
  { key: 'e', action: { name: 'Edit' }, parts: ['board', 'agents', 'drawer'] },
  { key: 'Q', action: { name: 'Queue' }, parts: ['board'] },
  { key: 'u', action: { name: 'Unqueue' } },
  { key: 'p', action: { name: 'HandBack' } },
  { key: 'a', action: { name: 'ToggleAskBefore' } },
  { key: 'o', action: { name: 'OpenPr' } },
  { key: 'O', action: { name: 'OpenRepo' } },
  { key: 't', action: { name: 'TokenDialog' }, token: true },
  { key: 'A', action: { name: 'ClaudeToken' } },
  { key: '/', action: { name: 'Search' } },
  { key: '?', action: { name: 'Keys' } },
  { key: ':', action: { name: 'Jump' } },
  { key: 'Cmd-K', action: { name: 'Jump' } },
  { key: 'Ctrl-K', action: { name: 'Jump' }, mac: false },
  { key: '[', action: { name: 'Hide', part: 'projects' } },
  { key: '-', action: { name: 'Hide', part: 'board' } },
  { key: '=', action: { name: 'Hide', part: 'agents' } },
  { key: ']', action: { name: 'Hide', part: 'drawer' } },
  { key: 'z', action: { name: 'Zoom' } },
  { key: 'Escape', action: { name: 'Close' } },
]

export interface KeyInput {
  key: string
  code: string
  ctrlKey: boolean
  metaKey: boolean
  altKey: boolean
  shiftKey: boolean
}

/** The name a binding is looked up by, or null for a key the page leaves to the browser. */
export function keyName(e: KeyInput, mac: boolean): string | null {
  if (e.ctrlKey && e.code === 'BracketRight') return 'Ctrl-]'
  if (e.metaKey && !e.ctrlKey && !e.altKey && (e.key === 'k' || e.key === 'K')) return 'Cmd-K'
  if (e.ctrlKey && !e.metaKey && !e.altKey) {
    if (mac && ['h', 'j', 'k', 'l'].includes(e.key.toLowerCase())) return `Ctrl-${e.key.toLowerCase()}`
    // Ctrl-Shift-K is Firefox's web console: left to the browser.
    if (!mac && !e.shiftKey && e.key.toLowerCase() === 'k') return 'Ctrl-K'
    return null
  }
  if (!mac && e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
    const k = { KeyH: 'h', KeyJ: 'j', KeyK: 'k', KeyL: 'l' }[e.code as 'KeyH']
    return k ? `Alt-${k}` : null
  }
  if (e.ctrlKey || e.metaKey || e.altKey) return null
  if (e.shiftKey && (e.key.startsWith('Arrow') || e.key === 'Tab')) return null
  return e.key
}

export interface KeyCtx {
  focus: Part
  inSession: boolean
  typing: boolean
  overlay: boolean
  mac: boolean
  singleKeys: boolean
  tokenNeeded: boolean
}

/** The action of a key press, if it is bound (port of `key_action`, src/tui/input.rs). */
export function keyAction(e: KeyInput, ctx: KeyCtx): WebAction | null {
  const key = keyName(e, ctx.mac)
  if (key === null) return null
  if (ctx.inSession) return key === 'Ctrl-]' ? { name: 'LeaveSession' } : null
  if (ctx.overlay) return key === 'Escape' ? { name: 'Close' } : null
  if (ctx.typing) return null
  if (!ctx.singleKeys && [...key].length === 1) return null
  const hit = BINDINGS.find(
    (b) =>
      b.key === key &&
      !b.session &&
      (!b.parts || b.parts.includes(ctx.focus)) &&
      (b.mac === undefined || b.mac === ctx.mac) &&
      (!b.token || ctx.tokenNeeded),
  )
  return hit ? hit.action : null
}

/** `Ctrl-]`, for the xterm custom key handler. */
export function isLeaveKey(e: KeyInput): boolean {
  return e.ctrlKey && e.code === 'BracketRight'
}

/** A target whose keys are text: the single-letter keys must not act there. */
export function isTextTarget(
  el: { tagName: string; isContentEditable?: boolean; closest?: (s: string) => unknown } | null,
): boolean {
  if (!el) return false
  if (['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName)) return true
  if (el.isContentEditable) return true
  return Boolean(el.closest?.('.xterm'))
}

/**
 * A control (button, link, radio) that the keyboard Tab reached inside the details part: the
 * board keys must not act from there, as the control has its own keys. A control the mouse
 * focused (`clicked`) does not count, so the page's keys still work after a click; the
 * browser makes it `:focus-visible` at the first key, so that alone cannot tell.
 */
export function isKeyboardControl(
  el: { closest?: (s: string) => unknown; matches?: (s: string) => boolean } | null,
  clicked = false,
): boolean {
  if (clicked || !el?.closest) return false
  if (!el.closest('.drawer')) return false
  if (!el.closest('button, a, [role="radio"], [role="radiogroup"], [role="switch"]')) return false
  return Boolean(el.matches?.(':focus-visible'))
}

export function isMac(nav: { userAgentData?: { platform?: string }; platform?: string }): boolean {
  return /mac/i.test(nav.userAgentData?.platform ?? nav.platform ?? '')
}

export interface HelpRow {
  label: string
  keys: string[]
  text: string
  mac?: boolean
}

/** The `?` overlay rows: texts from `KEYS` in src/tui/input.rs, changed only where the web differs. */
export const KEY_HELP: HelpRow[] = [
  {
    label: 'j / k, ↓ / ↑',
    keys: ['j', 'k', 'ArrowDown', 'ArrowUp'],
    text: 'move down / up in the focused part (the agents view: agent)',
  },
  {
    label: 'h / l, ← / →',
    keys: ['h', 'l', 'ArrowLeft', 'ArrowRight'],
    text: 'previous / next lane of the board (not in the agents view)',
  },
  { label: 'J / K', keys: ['J', 'K'], text: 'next / previous project' },
  { label: 'D', keys: ['D'], text: 'on the projects part: remove the project (asks first)' },
  { label: 'C', keys: ['C'], text: 'on the projects part: add a computer (checks it over ssh, then saves it)' },
  {
    label: 'T',
    keys: ['T'],
    text: "on the projects part: the project's toolchains (space toggles, enter saves)",
  },
  { label: 'tab', keys: ['Tab'], text: 'next agent' },
  {
    label: 'ctrl-h/j/k/l',
    keys: ['Ctrl-h', 'Ctrl-j', 'Ctrl-k', 'Ctrl-l'],
    text: 'focus the part to the left / below / above / right',
    mac: true,
  },
  {
    label: 'alt-h/j/k/l',
    keys: ['Alt-h', 'Alt-j', 'Alt-k', 'Alt-l'],
    text: 'focus the part to the left / below / above / right',
    mac: false,
  },
  { label: 'n', keys: ['n'], text: 'next ticket that needs you' },
  { label: 'enter', keys: ['Enter'], text: 'open the ticket, or answer its question' },
  { label: 'shift-enter', keys: [], text: 'new line in the answer box' },
  {
    label: 'N',
    keys: ['N'],
    text: 'new ticket (on the board) / new project (on the projects part)',
  },
  {
    label: 'R',
    keys: ['R'],
    text: "refresh the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes",
  },
  {
    label: 'H / L',
    keys: ['H', 'L'],
    text: 'move the card to the previous / next lane (not in the agents view)',
  },
  { label: 'e', keys: ['e'], text: 'edit the ticket; on a project, its playbook' },
  { label: 'o', keys: ['o'], text: "open the ticket's pull request in the browser" },
  { label: 'O', keys: ['O'], text: "open the project's repository page in the browser" },
  { label: 'Q', keys: ['Q'], text: 'queue the selected ticket (on the board)' },
  { label: 'u', keys: ['u'], text: 'unqueue the ticket' },
  {
    label: '[ / - / = / ]',
    keys: ['[', '-', '=', ']'],
    text: 'hide or show the left part / board / agents / details',
  },
  { label: 'z', keys: ['z'], text: 'zoom the focused part (z or esc goes back)' },
  { label: 'esc', keys: ['Escape'], text: 'leave zoom; else close the open box; with none open, the toasts' },
  {
    label: 'enter/i',
    keys: ['i'],
    text: "agents view: go into the selected agent's session (ctrl-] leaves)",
  },
  { label: 'ctrl-]', keys: ['Ctrl-]'], text: "leave the agent's session" },
  { label: 'p', keys: ['p'], text: 'hand the session back to the pipeline (/next)' },
  { label: 'a', keys: ['a'], text: 'toggle ask before each step' },
  {
    label: 't',
    keys: ['t'],
    text: 'on a token-blocked ticket or a project whose token is expiring: the GitHub token box',
  },
  { label: '/', keys: ['/'], text: 'search' },
  { label: '?', keys: ['?'], text: 'this list' },
  {
    label: ': or cmd-k',
    keys: [':', 'Cmd-K'],
    text: 'jump box: a ticket, a project or a command',
    mac: true,
  },
  {
    label: ': or ctrl-k',
    keys: [':', 'Cmd-K', 'Ctrl-K'],
    text: "jump box: a ticket, a project or a command (ctrl-k takes the browser's search-bar shortcut; : does not)",
    mac: false,
  },
  {
    label: 'A',
    keys: ['A'],
    text: "the agents' Claude token: check it again (r) or paste a new one",
  },
]

export function helpFor(mac: boolean): HelpRow[] {
  return KEY_HELP.filter((r) => r.mac === undefined || r.mac === mac)
}
