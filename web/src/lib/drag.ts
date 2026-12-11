// Dragging a card to another column. The rules are the terminal app's (moves.ts).
import { laneOf } from './board'
import { dropTarget, fixedReason } from './moves'
import type { Status } from './types'

export interface CardDrag {
  id: string
  from: Status
  hasPr: boolean
  /** The column the pointer is over. */
  over: Status | null
}

/** How a column looks while a card is dragged over it. */
export function columnMark(d: CardDrag | null, column: Status): 'ok' | 'no' | null {
  // Over its own lane (blocked shares the needs you lane): nothing to show.
  if (!d || d.over !== column || laneOf(d.from) === laneOf(column)) return null
  return dropTarget(d.from, column, d.hasPr) ? 'ok' : 'no'
}

/** The status the card takes when dropped now, or null when nothing should happen. */
export function dropResult(d: CardDrag): Status | null {
  return d.over ? dropTarget(d.from, d.over, d.hasPr) : null
}

/** Why the column under the card refuses it (the terminal app's words). */
export function refusalText(d: CardDrag): string {
  return fixedReason(d.from) ?? 'nowhere to move it that way'
}

/** A drag whose card was redrawn elsewhere (its status changed, or it is gone) never gets its `dragend`: drop it. */
export function liveDrag(d: CardDrag | null, tickets: { id: string; status: string }[]): CardDrag | null {
  if (!d) return null
  return tickets.some((t) => t.id === d.id && t.status === d.from) ? d : null
}
