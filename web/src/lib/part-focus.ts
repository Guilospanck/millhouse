import type { Part } from './board-nav'

/**
 * The browser's own focus kept in line with the page's selection. A mouse click leaves the
 * browser's focus on what was clicked (a project row, a card, an agent, a field); after the
 * keys move the selection somewhere else, Enter, Space and typed text would still go there.
 * Each part's wrapper carries `data-part`, each selectable row `data-row` (a card's ticket id,
 * an agent's ticket id, a project name, `''` for "all").
 */

/** The selected row of each part that has rows; `null` is none. */
export type RowKeys = Partial<Record<Part, string | null>>

/** The DOM element calls these rules make. */
export interface FocusEl {
  closest(selector: string): FocusEl | null
  getAttribute(name: string): string | null
}

const PART_NAMES: readonly string[] = ['projects', 'board', 'agents', 'drawer']

/** The part an element is in, or null outside the parts (a dialog, a toast, the page). */
export function partOf(el: FocusEl | null): Part | null {
  const p = el?.closest('[data-part]')?.getAttribute('data-part') ?? null
  return p !== null && PART_NAMES.includes(p) ? (p as Part) : null
}

/** The browser's focus is inside another part than the selected one: it must let go. */
export function strayFocus(el: FocusEl | null, focus: Part): boolean {
  const p = partOf(el)
  return p !== null && p !== focus
}

/**
 * The browser's focus is on a row of a part whose selection has since moved: the row it should
 * go to (the selected one), `null` to let go when no row is selected, or `undefined` to leave
 * it where it is.
 */
export function rowFocus(el: FocusEl | null, rows: RowKeys): string | null | undefined {
  const row = el?.closest('[data-row]')?.getAttribute('data-row')
  const p = partOf(el)
  if (row === undefined || row === null || p === null) return undefined
  const want = rows[p]
  if (want === undefined || want === row) return undefined
  return want
}

/**
 * Enter or Space on a focused button or link is its own click, except on the selected row of
 * its part (the card under the cursor, the selected agent, the selected project): there the
 * key does what it does from the keyboard alone (Enter opens or goes in, Space nothing).
 */
export function keyClicks(el: FocusEl | null, rows: RowKeys): boolean {
  const control = el?.closest('button, a') ?? null
  if (control === null) return false
  // The control itself must be the row: a link inside a card keeps its own keys.
  const row = control.getAttribute('data-row')
  const p = partOf(control)
  if (row === null || p === null) return true
  return rows[p] !== row
}

/** A control the keys would click although it is not one: the selected row, for Space. */
export function selectedRow(el: FocusEl | null, rows: RowKeys): boolean {
  return el?.closest('button, a') != null && !keyClicks(el, rows)
}

/**
 * Where a closing dialog's focus goes, given where it came from (`el`): `'back'` to it when it
 * is outside the parts, or in the selected part and not a row the selection has left;
 * otherwise `'row'`, the selected row of the selected part, or `'none'` when that part has no
 * selected row (the keys then act on the selected part from the page).
 */
export function focusReturn(el: FocusEl | null, focus: Part, rows: RowKeys): 'back' | 'row' | 'none' {
  const p = partOf(el)
  if (p === null) return 'back'
  if (p === focus && rowFocus(el, rows) === undefined) return 'back'
  const want = rows[focus]
  return want === undefined || want === null ? 'none' : 'row'
}
