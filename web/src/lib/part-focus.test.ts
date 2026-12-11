import { describe, expect, it } from 'vitest'
import { enterClicks, partOf, rowFocus, strayFocus, type FocusEl, type RowKeys } from './part-focus'

/** A fake element: a tag, attributes and a parent, enough for `closest` with the selectors used. */
function node(tag: string, attrs: Record<string, string> = {}, parent: FocusEl | null = null): FocusEl {
  const self: FocusEl = {
    getAttribute: (n) => attrs[n] ?? null,
    closest: (s) => {
      const hit =
        s === 'button, a' ? tag === 'button' || tag === 'a' : s === '[data-part]' ? 'data-part' in attrs : s === '[data-row]' ? 'data-row' in attrs : false
      return hit ? self : (parent?.closest(s) ?? null)
    },
  }
  return self
}

const board = node('div', { 'data-part': 'board' })
const card = (id: string) => node('button', { 'data-row': id }, board)
const projects = node('div', { 'data-part': 'projects' })
const project = (name: string) => node('button', { 'data-row': name }, projects)
const agents = node('div', { 'data-part': 'agents' })
const drawer = node('div', { 'data-part': 'drawer' })
const field = node('input', {}, drawer)
const rows: RowKeys = { board: 'p/T-0002', agents: 'p/T-0005', projects: '' }

describe('partOf', () => {
  it('names the part from the wrapper, nothing outside the parts', () => {
    expect(partOf(card('p/T-0001'))).toBe('board')
    expect(partOf(field)).toBe('drawer')
    expect(partOf(node('button'))).toBeNull()
    expect(partOf(null)).toBeNull()
    expect(partOf(node('div', { 'data-part': 'nope' }))).toBeNull()
  })
})

describe('strayFocus', () => {
  it('a project row clicked, then the keys move to the board: the row lets go', () => {
    expect(strayFocus(project('kestrel'), 'board')).toBe(true)
  })
  it('a details field while the board is selected lets go', () => {
    expect(strayFocus(field, 'board')).toBe(true)
  })
  it('focus in the selected part, or outside every part (a dialog, a toast), stays', () => {
    expect(strayFocus(field, 'drawer')).toBe(false)
    expect(strayFocus(node('button'), 'agents')).toBe(false)
    expect(strayFocus(null, 'board')).toBe(false)
  })
})

describe('rowFocus', () => {
  it('a clicked card the cursor left: the focus goes to the cursor card', () => {
    expect(rowFocus(card('p/T-0001'), rows)).toBe('p/T-0002')
  })
  it('the selected row keeps it', () => {
    expect(rowFocus(card('p/T-0002'), rows)).toBeUndefined()
    expect(rowFocus(project(''), rows)).toBeUndefined()
  })
  it('a project row after the filter went back to "all": the "all" row', () => {
    expect(rowFocus(project('kestrel'), rows)).toBe('')
  })
  it('no selection left in the part: let go', () => {
    expect(rowFocus(node('button', { 'data-row': 'p/T-0001' }, agents), { agents: null })).toBeNull()
  })
  it('not a row, or a part without rows: left alone', () => {
    expect(rowFocus(field, rows)).toBeUndefined()
    expect(rowFocus(node('button', {}, board), rows)).toBeUndefined()
    expect(rowFocus(node('button', { 'data-row': 'x' }, drawer), rows)).toBeUndefined()
  })
})

describe('enterClicks', () => {
  it('Enter on the selected row is the page Enter (open, enter the session, go to the board)', () => {
    expect(enterClicks(card('p/T-0002'), rows)).toBe(false)
    expect(enterClicks(project(''), rows)).toBe(false)
    expect(enterClicks(node('button', { 'data-row': 'p/T-0005' }, agents), rows)).toBe(false)
  })
  it('Enter on another row (reached with Tab) is its click: it selects that row', () => {
    expect(enterClicks(card('p/T-0001'), rows)).toBe(true)
    expect(enterClicks(project('kestrel'), rows)).toBe(true)
  })
  it('Enter on other buttons and links is their click; a link inside the selected card too', () => {
    expect(enterClicks(node('button', {}, drawer), rows)).toBe(true)
    expect(enterClicks(node('a', {}, card('p/T-0002')), rows)).toBe(true)
    expect(enterClicks(node('button'), rows)).toBe(true)
  })
  it('Enter elsewhere is not a click', () => {
    expect(enterClicks(field, rows)).toBe(false)
    expect(enterClicks(null, rows)).toBe(false)
  })
})
