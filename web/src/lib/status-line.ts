import type { Part } from './board-nav'
import { asking } from './needs-you'
import type { WebAction } from './keymap'
import { claudeTokenWarns } from './toasts'
import type { RunnerStatus, Summary, Ticket } from './types'

export interface StatusHint {
  keys: string
  text: string
  action?: WebAction
  /** The BINDINGS key it stands for. */
  key?: string
}

/** What decides the keys of the bottom line (`Screen` and the `App` fields of src/tui/view/bottom.rs). */
export interface HintScreen {
  mac: boolean
  /** The selected part. */
  focus: Part
  /** The zoomed part, if any. */
  zoom?: Part | null
  /** In an agent's session every key but ctrl-] goes to it. */
  inSession?: boolean
  /** A project is selected (`D remove project`). */
  project?: boolean
  /** The left part is on a GitHub project row (`t github token`). */
  tokenProject?: boolean
  /** A ticket needs you (`n next needs you` is offered only then); unset counts as yes. */
  needs?: boolean
  /** The ticket the keys act on has a pull request (`o open PR` is offered only then); unset counts as yes. */
  pr?: boolean
}

const h = (keys: string, text: string, action?: WebAction, key?: string): StatusHint => ({ keys, text, action, key })

/** The keys of a part, the same zoomed or not (`part_keys`). Only keys the page binds are listed. */
function partKeys(s: HintScreen, p: Part): StatusHint[] {
  switch (p) {
    case 'projects': {
      const keys = [
        h('J/K', 'project'),
        h('N', 'new project', { name: 'NewProject' }, 'N'),
        h('C', 'add computer', { name: 'AddComputer' }, 'C'),
        h('e', 'playbook', { name: 'EditPlaybook' }, 'e'),
      ]
      if (s.project) {
        keys.splice(2, 0, h('D', 'remove project', { name: 'RemoveProject' }, 'D'))
        keys.splice(3, 0, h('T', 'toolchains', { name: 'Toolchains' }, 'T'))
      }
      if (s.tokenProject) keys.push(h('t', 'github token', { name: 'TokenDialog' }, 't'))
      return keys
    }
    case 'board':
      return [
        h('H/L', 'move card'),
        h('Q', 'queue', { name: 'Queue' }, 'Q'),
        h('N', 'new ticket', { name: 'NewTicket' }, 'N'),
        h('enter', 'open', { name: 'Open' }, 'Enter'),
      ]
    // The terminal app's `enter open` here walks the steps summary; the page's steps are clicked.
    case 'drawer':
      return [...(s.pr === false ? [] : [h('o', 'open PR', { name: 'OpenPr' }, 'o')]), h('e', 'edit', { name: 'Edit' }, 'e')]
    // The terminal app's `t shell` has no web side yet (docs/parity.json, Shell: later).
    case 'agents':
      return [
        h('enter/i', 'go in', { name: 'EnterSession' }, 'i'),
        ...(s.pr === false ? [] : [h('o', 'open PR', { name: 'OpenPr' }, 'o')]),
        h('p', 'hand back', { name: 'HandBack' }, 'p'),
        h('a', 'ask before each step', { name: 'ToggleAskBefore' }, 'a'),
      ]
  }
}

/**
 * The keys on the right of the bottom line, as the terminal app's `hint_for` builds them:
 * `n` and the jump box, the selected part's keys, then zoom and `?`; zoomed, the part's keys
 * then the way back; in an agent's session only the key that leaves it. `q quit` has no web
 * side (nothing to quit in a tab), so it is left out.
 */
export function statusHints(s: HintScreen): StatusHint[] {
  const part = s.zoom ?? s.focus
  if (part === 'agents' && s.inSession) return [h('ctrl-]', 'leave the session', { name: 'LeaveSession' }, 'Ctrl-]')]
  const keys = h('?', 'keys', { name: 'Keys' }, '?')
  if (s.zoom) return [...partKeys(s, part), h('z/esc', 'unzoom', { name: 'Zoom' }, 'z'), keys]
  return [
    ...(s.needs === false ? [] : [h('n', 'next needs you', { name: 'NextNeedsYou' }, 'n')]),
    s.mac ? h('⌘K', 'jump', { name: 'Jump' }, 'Cmd-K') : h('ctrl-K', 'jump', { name: 'Jump' }, 'Ctrl-K'),
    ...partKeys(s, part),
    h('z', 'zoom', { name: 'Zoom' }, 'z'),
    keys,
  ]
}

export function statusCounts(tickets: Ticket[]): { needs: number; working: number } {
  return { needs: asking(tickets).length, working: tickets.filter((t) => t.status === 'working').length }
}

/**
 * The bottom line across computers: needs you and working summed over every computer of the
 * overview, and today's cost over those that answered (this Mac or connected).
 */
export function overviewCounts(overview: Summary[]): { needs: number; working: number; today: number } {
  const ps = overview.flatMap((s) => s.projects)
  return {
    needs: ps.reduce((n, p) => n + p.needs_you, 0),
    working: ps.reduce((n, p) => n + p.working, 0),
    today: overview.filter((s) => s.state === 'local' || s.state === 'connected').reduce((n, s) => n + (s.cost_today_usd ?? 0), 0),
  }
}

/** The warning from a check that found an agents' Claude token not accepted until one finds it ok (`claude_token_warning`); null for ok or a plain unknown. */
export function claudeTokenWarning(status: RunnerStatus | null): string | null {
  const tokens = status?.claude_tokens
  if (!tokens) return null
  return Object.values(tokens).some(claudeTokenWarns) ? '⚠ Claude token · A' : null
}
