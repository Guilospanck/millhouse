import type { Part } from './board-nav'

/**
 * Which parts of the page are shown, zoomed and how big: the terminal app's layout
 * (src/tui/layout.rs). `drawer` is the details part; it is on screen only while a ticket is
 * open, so the page adds it to `hidden` itself while none is.
 */
export interface Layout {
  hidden: Part[]
  zoom: Part | null
  sizes: Sizes
}

/**
 * Saved part sizes, in per-mille: `left` and `details` of the page's width, `board` of the
 * middle's height. `null` is the built-in size.
 */
export interface Sizes {
  left: number | null
  details: number | null
  board: number | null
}

/** A draggable edge between two parts. */
export type Edge = 'left' | 'details' | 'board'

/** Every part, in screen order. */
export const PARTS: Part[] = ['projects', 'board', 'agents', 'drawer']

export const NO_SIZES: Sizes = { left: null, details: null, board: null }
export const DEFAULT_LAYOUT: Layout = { hidden: [], zoom: null, sizes: NO_SIZES }

/** Where the focus goes when its part is hidden: the first of these on screen. */
const FOCUS_ORDER: Part[] = ['board', 'agents', 'projects', 'drawer']

/** Said when a layout key is pressed on the narrow page, whose parts are fixed. */
export const NEEDS_WIDE = 'hiding, zooming and resizing parts need a wider window'

/** The focused part, or the first part on screen when it is hidden. */
export function focusOn(l: Layout, focus: Part): Part {
  return visible(l, focus) ? focus : (FOCUS_ORDER.find((q) => visible(l, q)) ?? focus)
}

export function visible(l: Layout, p: Part): boolean {
  return !l.hidden.includes(p)
}

/** The zoomed part, when it is on screen. */
export function zoomed(l: Layout): Part | null {
  return l.zoom !== null && visible(l, l.zoom) ? l.zoom : null
}

const inOrder = (hidden: Part[]) => PARTS.filter((p) => hidden.includes(p))

/**
 * Hide or show a part (`Layout::toggle`): any part can be hidden, but never the last one on
 * screen. Hiding the focused part moves the focus to a visible one (board, agents, projects,
 * details). While a part is zoomed, another part's key leaves the zoom and shows exactly the
 * zoomed part and that one, with the focus on the part just asked for.
 */
export function toggle(l: Layout, focus: Part, p: Part): { layout: Layout; focus: Part } {
  const z = l.zoom
  if (z !== null && p !== z) {
    return { layout: { ...l, zoom: null, hidden: PARTS.filter((q) => q !== z && q !== p) }, focus: p }
  }
  if (l.hidden.includes(p)) return { layout: { ...l, hidden: l.hidden.filter((q) => q !== p) }, focus }
  if (PARTS.every((q) => q === p || l.hidden.includes(q))) return { layout: l, focus } // the last part stays
  const next: Layout = { ...l, hidden: inOrder([...l.hidden, p]), zoom: l.zoom === p ? null : l.zoom }
  const to = focus === p ? FOCUS_ORDER.find((q) => visible(next, q)) : undefined
  return { layout: next, focus: to ?? focus }
}

/** Zoom the focused part, or leave the zoom. */
export function zoomToggle(l: Layout, focus: Part): Layout {
  return { ...l, zoom: l.zoom !== null ? null : focus }
}

/** Set the size of one edge (per-mille, clamped to 0..=1000). */
export function resize(l: Layout, e: Edge, permille: number): Layout {
  const v = Math.round(Math.max(0, Math.min(1000, permille)))
  return { ...l, sizes: { ...l.sizes, [e]: v } }
}

/** One edge back to its built-in size. */
export function resetEdge(l: Layout, e: Edge): Layout {
  return { ...l, sizes: { ...l.sizes, [e]: null } }
}

export function isDefault(l: Layout): boolean {
  return l.hidden.length === 0 && l.zoom === null && l.sizes.left === null && l.sizes.details === null && l.sizes.board === null
}

/** The smallest a part gets, in pixels, and the most of the page a side part takes. */
export const MIN_LEFT = 140
export const MIN_DETAILS = 240
export const MAX_LEFT = 400
export const MAX_DETAILS = 450
export const MIN_ROW = 80

/**
 * The size a dragged edge may take, in per-mille of its `span` (pixels): the side parts keep
 * a least width and leave the middle most of the page, the board and the agents part each
 * keep a least height.
 */
export function clampEdge(e: Edge, permille: number, span: number): number {
  if (!(span > 0)) return Math.round(Math.max(0, Math.min(1000, permille)))
  const px = (n: number) => (n / span) * 1000
  const [lo, hi] =
    e === 'left' ? [px(MIN_LEFT), MAX_LEFT] : e === 'details' ? [px(MIN_DETAILS), MAX_DETAILS] : [px(MIN_ROW), 1000 - px(MIN_ROW)]
  return Math.round(Math.max(Math.min(lo, hi), Math.min(hi, permille)))
}

export interface Cell {
  /** `grid-column` and `grid-row` of the part. */
  col: string
  row: string
}

export interface PageGrid {
  columns: string
  rows: string
  /** A part that is not on screen has no cell. */
  cells: Record<Part, Cell | null>
  /** The row of the status line. */
  statusRow: string
  /** The edges that can be dragged. */
  edges: Edge[]
}

const FILL = 'minmax(0, 1fr)'
const STATUS = '20px'

/**
 * The page's grid for a layout (`areas`, src/tui/view.rs): the projects part, the middle
 * (board over agents) and the details part side by side. A zoomed part has the page to
 * itself. With neither the board nor the agents part, the side parts share the width.
 */
export function pageGrid(l: Layout): PageGrid {
  const cells: Record<Part, Cell | null> = { projects: null, board: null, agents: null, drawer: null }
  const z = zoomed(l)
  if (z !== null) {
    cells[z] = { col: '1', row: '1' }
    return { columns: FILL, rows: `${FILL} ${STATUS}`, cells, statusRow: '2', edges: [] }
  }
  const [left, board, agents, details] = PARTS.map((p) => visible(l, p))
  const middle = board || agents
  const pct = (permille: number) => `${permille / 10}%`
  const cols: string[] = []
  const col = (track: string) => String(cols.push(track))
  const both = board && agents
  const s = l.sizes
  const rows = !both
    ? [FILL]
    : s.board === null
      ? [FILL, 'minmax(0, 300px)']
      : [`minmax(${MIN_ROW}px, ${s.board}fr)`, `minmax(${MIN_ROW}px, ${1000 - s.board}fr)`]
  const all = `1 / ${rows.length + 1}`
  if (left) {
    const track = !middle ? FILL : s.left === null ? '232px' : `clamp(${MIN_LEFT}px, ${pct(s.left)}, ${pct(MAX_LEFT)})`
    cells.projects = { col: col(track), row: all }
  }
  if (middle) {
    const c = col(FILL)
    if (board) cells.board = { col: c, row: '1' }
    if (agents) cells.agents = { col: c, row: both ? '2' : '1' }
  }
  if (details) {
    const track = !middle ? FILL : s.details === null ? '340px' : `clamp(${MIN_DETAILS}px, ${pct(s.details)}, ${pct(MAX_DETAILS)})`
    cells.drawer = { col: col(track), row: all }
  }
  const edges: Edge[] = []
  if (left && middle) edges.push('left')
  if (details && middle) edges.push('details')
  if (both) edges.push('board')
  return { columns: cols.join(' '), rows: [...rows, STATUS].join(' '), cells, statusRow: String(rows.length + 1), edges }
}

/** localStorage key of the page's layout. */
export const LAYOUT_KEY = 'millhouse.layout'

const size = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? Math.round(Math.max(0, Math.min(1000, v))) : null)

/**
 * The saved layout; anything missing or unreadable is the default. Like the terminal app,
 * only the hidden parts and the sizes are kept, the page starts with the agents part shown,
 * and the details part is never saved as hidden (it follows the open ticket).
 */
export function readLayout(store: Pick<Storage, 'getItem'> | null): Layout {
  try {
    const v = JSON.parse(store?.getItem(LAYOUT_KEY) ?? 'null') as { hidden?: unknown; sizes?: Record<string, unknown> } | null
    if (v === null || typeof v !== 'object') return DEFAULT_LAYOUT
    const hidden = Array.isArray(v.hidden) ? (['projects', 'board'] as Part[]).filter((p) => (v.hidden as unknown[]).includes(p)) : []
    const s = v.sizes && typeof v.sizes === 'object' ? v.sizes : {}
    return { hidden, zoom: null, sizes: { left: size(s.left), details: size(s.details), board: size(s.board) } }
  } catch {
    return DEFAULT_LAYOUT
  }
}

export function writeLayout(l: Layout, store: Pick<Storage, 'setItem'> | null): void {
  try {
    store?.setItem(LAYOUT_KEY, JSON.stringify({ hidden: l.hidden.filter((p) => p !== 'drawer'), sizes: l.sizes }))
  } catch {
    // storage is unavailable: the layout just does not persist
  }
}

/**
 * Whether a hide/show key closes the open ticket: only the details part's own key does.
 * Another part's key, pressed while a part is zoomed, also drops the details from the
 * layout it computes; the ticket must stay open then (its unsaved edits with it).
 */
export function closesDetails(p: Part, hadDetails: boolean, wantsDetails: boolean): boolean {
  return p === 'drawer' && hadDetails && !wantsDetails
}
