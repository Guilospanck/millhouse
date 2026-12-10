import { asking } from './needs-you'
import type { WebAction } from './keymap'
import type { Ticket } from './types'

export interface StatusHint {
  keys: string
  text: string
  action?: WebAction
  /** The BINDINGS key it stands for. */
  key?: string
}

/** The key hints of the bottom status line, as the terminal app shows them; zoomed, the way back comes first. */
export function statusHints(mac: boolean, zoomed = false): StatusHint[] {
  const back: StatusHint[] = zoomed ? [{ keys: 'z/esc', text: 'leave zoom', action: { name: 'Zoom' }, key: 'z' }] : []
  return [
    ...back,
    { keys: 'n', text: 'next needs you', action: { name: 'NextNeedsYou' }, key: 'n' },
    mac
      ? { keys: '⌘K', text: 'jump', action: { name: 'Jump' }, key: 'Cmd-K' }
      : { keys: 'ctrl-K', text: 'jump', action: { name: 'Jump' }, key: 'Ctrl-K' },
    { keys: 'H/L', text: 'move card' },
    { keys: 'Q', text: 'queue', action: { name: 'Queue' }, key: 'Q' },
    { keys: 'N', text: 'new ticket', action: { name: 'NewTicket' }, key: 'N' },
    { keys: 'enter', text: 'open', action: { name: 'Open' }, key: 'Enter' },
    { keys: '?', text: 'keys', action: { name: 'Keys' }, key: '?' },
  ]
}

export function statusCounts(tickets: Ticket[]): { needs: number; working: number } {
  return { needs: asking(tickets).length, working: tickets.filter((t) => t.status === 'working').length }
}
