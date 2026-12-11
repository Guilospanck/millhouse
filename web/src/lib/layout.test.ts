import { describe, expect, it } from 'vitest'
import type { Part } from './board-nav'
import {
  clampEdge,
  DEFAULT_LAYOUT,
  isDefault,
  LAYOUT_KEY,
  pageGrid,
  readLayout,
  resetEdge,
  closesDetails,
  resize,
  toggle,
  visible,
  writeLayout,
  zoomed,
  zoomToggle,
} from './layout'
import type { Layout } from './layout'

const D = DEFAULT_LAYOUT
const hide = (l: Layout, focus: Part, ...ps: Part[]) => ps.reduce((r, p) => toggle(r.layout, r.focus, p), { layout: l, focus })

// The cases of src/tui/layout.rs, part for part: Left = projects, Live = agents, Details = drawer.
describe('toggle', () => {
  it('the agents part hides like any other', () => {
    const a = toggle(D, 'board', 'agents')
    expect(visible(a.layout, 'agents')).toBe(false)
    expect(visible(toggle(a.layout, a.focus, 'agents').layout, 'agents')).toBe(true)
  })
  it('the last visible part cannot be hidden', () => {
    const r = hide(D, 'board', 'projects', 'drawer', 'agents')
    expect(r.focus).toBe('board')
    expect(visible(toggle(r.layout, r.focus, 'board').layout, 'board')).toBe(true)
  })
  it('hiding the focused part moves focus to a visible part', () => {
    expect(toggle(D, 'agents', 'agents').focus).toBe('board')
    expect(toggle(D, 'board', 'board').focus).toBe('agents')
    expect(hide(D, 'board', 'agents', 'board').focus).toBe('projects')
    // Hiding another part keeps the focus.
    expect(toggle(D, 'projects', 'agents').focus).toBe('projects')
  })
  it('showing a part while zoomed tiles it beside the zoomed one', () => {
    const r = toggle({ ...D, zoom: 'agents' }, 'board', 'projects')
    expect(r.layout.zoom).toBeNull()
    expect(r.layout.hidden).toEqual(['board', 'drawer'])
    expect(r.focus).toBe('projects')
    const b = toggle({ ...D, zoom: 'board' }, 'board', 'projects')
    expect(b.layout.hidden).toEqual(['agents', 'drawer'])
    // A second press on the same key is the normal toggle: it hides the part again.
    const again = toggle(r.layout, r.focus, 'projects')
    expect(visible(again.layout, 'projects')).toBe(false)
    expect(again.focus).toBe('agents')
  })
  it('its own key while zoomed leaves the zoom and hides the part', () => {
    const r = toggle({ ...D, zoom: 'board' }, 'board', 'board')
    expect(r.layout.zoom).toBeNull()
    expect(visible(r.layout, 'board')).toBe(false)
    expect(r.focus).toBe('agents')
  })
})

describe('zoom', () => {
  it('toggles on the focused part', () => {
    const z = zoomToggle(D, 'agents')
    expect(z.zoom).toBe('agents')
    expect(zoomToggle(z, 'board').zoom).toBeNull()
  })
  it('a zoom on a part that is not on screen does not count', () => {
    expect(zoomed({ ...D, zoom: 'drawer', hidden: ['drawer'] })).toBeNull()
    expect(zoomed({ ...D, zoom: 'drawer' })).toBe('drawer')
  })
})

describe('sizes', () => {
  it('resize clamps to 0..1000 and resetEdge restores the built-in size', () => {
    expect(resize(D, 'details', 5000).sizes.details).toBe(1000)
    expect(resize(D, 'left', -3).sizes.left).toBe(0)
    const l = resize(resize(D, 'left', 250), 'board', 600.4)
    expect(l.sizes).toEqual({ left: 250, details: null, board: 600 })
    expect(isDefault(l)).toBe(false)
    expect(isDefault(resetEdge(resetEdge(l, 'left'), 'board'))).toBe(true)
  })
  it('a dragged edge keeps every part a least size', () => {
    // 1400 px wide: the projects part is 140 px (100 per-mille) to 40 % of the page.
    expect(clampEdge('left', 20, 1400)).toBe(100)
    expect(clampEdge('left', 250, 1400)).toBe(250)
    expect(clampEdge('left', 900, 1400)).toBe(400)
    // The details part: 240 px to 45 %.
    expect(clampEdge('details', 0, 1200)).toBe(200)
    expect(clampEdge('details', 800, 1200)).toBe(450)
    // 800 px high: the board and the agents part each keep 80 px.
    expect(clampEdge('board', 0, 800)).toBe(100)
    expect(clampEdge('board', 1000, 800)).toBe(900)
    expect(clampEdge('board', 500, 800)).toBe(500)
    // Too small for both: the middle.
    expect(clampEdge('board', 900, 100)).toBe(200)
    expect(clampEdge('board', 700, 0)).toBe(700)
  })
})

describe('pageGrid', () => {
  it('the default layout is the page as it was', () => {
    const open = pageGrid(D)
    expect(open.columns).toBe('232px minmax(0, 1fr) 340px')
    expect(open.rows).toBe('minmax(0, 1fr) minmax(0, 300px) 20px')
    expect(open.cells).toEqual({
      projects: { col: '1', row: '1 / 3' },
      board: { col: '2', row: '1' },
      agents: { col: '2', row: '2' },
      drawer: { col: '3', row: '1 / 3' },
    })
    expect(open.statusRow).toBe('3')
    expect(open.edges).toEqual(['left', 'details', 'board'])
    const closed = pageGrid({ ...D, hidden: ['drawer'] })
    expect(closed.columns).toBe('232px minmax(0, 1fr)')
    expect(closed.cells.drawer).toBeNull()
    expect(closed.edges).toEqual(['left', 'board'])
  })
  it('a hidden part leaves no track and no gap', () => {
    const g = pageGrid({ ...D, hidden: ['projects', 'agents', 'drawer'] })
    expect(g.columns).toBe('minmax(0, 1fr)')
    expect(g.rows).toBe('minmax(0, 1fr) 20px')
    expect(g.cells).toEqual({ projects: null, board: { col: '1', row: '1' }, agents: null, drawer: null })
    expect(g.statusRow).toBe('2')
    expect(g.edges).toEqual([])
    // Without the board the agents part takes the middle.
    expect(pageGrid({ ...D, hidden: ['board', 'drawer'] }).cells.agents).toEqual({ col: '2', row: '1' })
  })
  it('saved sizes become tracks that keep their least sizes', () => {
    const g = pageGrid({ ...D, sizes: { left: 250, details: 305, board: 600 } })
    expect(g.columns).toBe('clamp(140px, 25%, 40%) minmax(0, 1fr) clamp(240px, 30.5%, 45%)')
    expect(g.rows).toBe('minmax(80px, 600fr) minmax(80px, 400fr) 20px')
  })
  it('a zoomed part has the page to itself', () => {
    const g = pageGrid({ ...D, zoom: 'agents', sizes: { left: 250, details: null, board: 600 } })
    expect(g.columns).toBe('minmax(0, 1fr)')
    expect(g.rows).toBe('minmax(0, 1fr) 20px')
    expect(g.cells).toEqual({ projects: null, board: null, agents: { col: '1', row: '1' }, drawer: null })
    expect(g.edges).toEqual([])
  })
  it('with neither the board nor the agents part, the side parts share the width', () => {
    const g = pageGrid({ ...D, hidden: ['board', 'agents'], sizes: { left: 250, details: 300, board: null } })
    expect(g.columns).toBe('minmax(0, 1fr) minmax(0, 1fr)')
    expect(g.cells.projects).toEqual({ col: '1', row: '1 / 2' })
    expect(g.cells.drawer).toEqual({ col: '2', row: '1 / 2' })
    expect(g.edges).toEqual([])
  })
})

describe('the saved layout', () => {
  const store = (init: string | null = null) => {
    let v = init
    return { getItem: () => v, setItem: (_k: string, s: string) => void (v = s), text: () => v }
  }
  it('round-trips the hidden parts and the sizes, not the zoom or the details part', () => {
    const s = store()
    const l: Layout = { hidden: ['projects', 'board', 'drawer'], zoom: 'agents', sizes: { left: 250, details: null, board: 600 } }
    writeLayout(l, s)
    expect(JSON.parse(s.text()!)).toEqual({ hidden: ['projects', 'board'], sizes: { left: 250, details: null, board: 600 } })
    expect(readLayout(s)).toEqual({ hidden: ['projects', 'board'], zoom: null, sizes: { left: 250, details: null, board: 600 } })
  })
  it('the page starts with the agents part shown', () => {
    expect(readLayout(store('{"hidden":["agents","board"]}')).hidden).toEqual(['board'])
  })
  it('junk, a missing value and a storage that throws give the default', () => {
    expect(readLayout(store())).toEqual(D)
    expect(readLayout(store('not json'))).toEqual(D)
    expect(readLayout(store('[1]'))).toEqual(D)
    expect(readLayout(store('{"hidden":"x","sizes":{"left":"big","board":4000}}'))).toEqual({ ...D, sizes: { left: null, details: null, board: 1000 } })
    expect(readLayout(null)).toEqual(D)
    const broken = {
      getItem: () => {
        throw new Error('denied')
      },
      setItem: () => {
        throw new Error('denied')
      },
    }
    expect(readLayout(broken)).toEqual(D)
    expect(() => writeLayout(D, broken)).not.toThrow()
    expect(() => writeLayout(D, null)).not.toThrow()
  })
  it('uses its own key', () => {
    expect(LAYOUT_KEY).toBe('millhouse.layout')
  })
})

describe('closesDetails', () => {
  it('only the details key closes the open ticket', () => {
    expect(closesDetails('drawer', true, false)).toBe(true)
    expect(closesDetails('projects', true, false)).toBe(false)
    expect(closesDetails('drawer', false, false)).toBe(false)
    expect(closesDetails('drawer', true, true)).toBe(false)
  })
})
