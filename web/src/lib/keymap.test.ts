import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/input.rs?raw'
import { BINDINGS, KEY_HELP, keyName, helpFor, isKeyboardControl, isLeaveKey, isMac, isTextTarget, keyAction, type KeyCtx, type KeyInput } from './keymap'
import type { Part } from './board-nav'

function ev(key: string, mods: Partial<KeyInput> = {}, code = ''): KeyInput {
  return { key, code, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods }
}
function ctx(over: Partial<KeyCtx> = {}): KeyCtx {
  return {
    focus: 'board',
    inSession: false,
    typing: false,
    overlay: false,
    mac: true,
    singleKeys: true,
    tokenNeeded: false,
    ...over,
  }
}
const name = (e: KeyInput, c: Partial<KeyCtx> = {}) => keyAction(e, ctx(c))?.name ?? null
const on = (focus: Part) => ({ focus })

describe('keyName', () => {
  it('Ctrl-Shift-K off macOS is the browser console, not the jump box', () => {
    expect(keyName(ev('K', { ctrlKey: true, shiftKey: true }), false)).toBeNull()
    expect(keyName(ev('k', { ctrlKey: true }), false)).toBe('Ctrl-K')
  })
})

describe('KEY_HELP texts match the terminal app', () => {
  it.each([
    ['n', 'next ticket that needs you'],
    ['R', "refresh the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes"],
    ['/', 'search'],
    ['N', 'new ticket (on the board) / new project (on the projects part)'],
    ['[ / - / = / ]', 'hide or show the left part / board / agents / details'],
    ['z', 'zoom the focused part (z or esc goes back)'],
    ['C', 'on the projects part: add a computer (checks it over ssh, then saves it)'],
    ['A', "the agents' Claude token: check it again (r) or paste a new one"],
  ])('%s', (label, text) => {
    expect(KEY_HELP.some((r) => r.label === label && r.text === text)).toBe(true)
    expect(rust.includes(`"${label}",\n        "${text}"`) || rust.includes(`("${label}", "${text}")`)).toBe(true)
  })
})

describe('keymap', () => {
  it('letters by part', () => {
    expect(name(ev('N'), on('board'))).toBe('NewTicket')
    expect(name(ev('N'), on('projects'))).toBe('NewProject')
    expect(name(ev('N'), on('agents'))).toBeNull()
    expect(name(ev('e'), on('projects'))).toBe('EditPlaybook')
    expect(name(ev('e'), on('board'))).toBe('Edit')
    expect(name(ev('D'), on('board'))).toBeNull()
    expect(name(ev('Q'), on('drawer'))).toBeNull()
    expect(name(ev('h'), on('agents'))).toBeNull()
    expect(name(ev('H'), on('agents'))).toBeNull()
    expect(name(ev('Enter'), on('agents'))).toBe('EnterSession')
    expect(name(ev('Enter'), on('board'))).toBe('Open')
    expect(name(ev('Tab'), on('board'))).toBeNull()
    expect(name(ev('Tab'), on('agents'))).toBe('NextTab')
    expect(name(ev('t'))).toBeNull()
    expect(name(ev('t'), { tokenNeeded: true })).toBe('TokenDialog')
    expect(keyAction(ev('J'), ctx())).toEqual({ name: 'Project', dir: 'down' })
  })
  it('C adds a computer on the projects part only, as in the terminal app', () => {
    expect(name(ev('C'), on('projects'))).toBe('AddComputer')
    for (const p of ['board', 'agents', 'drawer'] as Part[]) expect(name(ev('C'), on(p))).toBeNull()
    expect(rust.includes(`'C' if ctx.focus == Part::Left => AddComputer`)).toBe(true)
    expect(name(ev('C'), { focus: 'projects', singleKeys: false })).toBeNull()
  })
  it('never acts while typing', () => {
    for (const e of [ev('j'), ev('?'), ev(':'), ev('k', { metaKey: true })])
      expect(keyAction(e, ctx({ typing: true }))).toBeNull()
  })
  it('a dialog takes everything but Escape', () => {
    expect(name(ev('j'), { overlay: true })).toBeNull()
    expect(keyAction(ev('Escape'), ctx({ overlay: true }))).toEqual({ name: 'Close' })
  })
  it('ctrl-] outside a session is not bound', () => {
    expect(name(ev(']', { ctrlKey: true }, 'BracketRight'))).toBeNull()
  })
  it('the session pane takes every key but ctrl-]', () => {
    expect(name(ev('j'), { inSession: true })).toBeNull()
    expect(name(ev('Escape'), { inSession: true })).toBeNull()
    expect(name(ev(']', { ctrlKey: true }, 'BracketRight'), { inSession: true })).toBe('LeaveSession')
    expect(name(ev('5', { ctrlKey: true }, 'BracketRight'), { inSession: true })).toBe('LeaveSession')
    expect(isLeaveKey(ev('5', { ctrlKey: true }, 'BracketRight'))).toBe(true)
    expect(isLeaveKey(ev(']', {}, 'BracketRight'))).toBe(false)
  })
  it('platform keys', () => {
    const k = ev('k', { ctrlKey: true })
    expect(keyAction(k, ctx({ mac: true }))).toEqual({ name: 'FocusPart', dir: 'up' })
    expect(name(k, { mac: false })).toBe('Jump')
    expect(name(ev('h', { ctrlKey: true }), { mac: false })).toBeNull()
    expect(name(ev('k', { metaKey: true }), { mac: true })).toBe('Jump')
    expect(name(ev('k', { metaKey: true }), { mac: false })).toBe('Jump')
  })
  it("browser keys stay the browser's", () => {
    for (const e of [
      ev('c', { ctrlKey: true }),
      ev('l', { metaKey: true }),
      ev('w', { metaKey: true }),
      ev('t', { metaKey: true }),
      ev('Tab', { shiftKey: true }),
      ev('ArrowDown', { shiftKey: true }),
      ev('j', { altKey: true }),
    ])
      expect(keyAction(e, ctx())).toBeNull()
  })
  it('unbound terminal app keys are not bound', () => {
    for (const focus of ['projects', 'board', 'agents', 'drawer'] as Part[])
      for (const key of ['q', 'S', 'M'])
        expect(keyAction(ev(key), ctx({ focus }))).toBeNull()
  })
  it('single-letter keys can be turned off', () => {
    const off = { singleKeys: false }
    for (const key of ['j', 'n', '?', ':']) expect(name(ev(key), off)).toBeNull()
    expect(name(ev('Enter'), off)).toBe('Open')
    expect(name(ev('ArrowDown'), off)).toBe('Move')
    expect(name(ev('Escape'), off)).toBe('Close')
    expect(name(ev('k', { metaKey: true }), off)).toBe('Jump')
    expect(name(ev('k', { ctrlKey: true }), off)).toBe('FocusPart')
  })
  it('text targets', () => {
    for (const tagName of ['INPUT', 'TEXTAREA', 'SELECT']) expect(isTextTarget({ tagName })).toBe(true)
    expect(isTextTarget({ tagName: 'DIV', isContentEditable: true })).toBe(true)
    expect(isTextTarget({ tagName: 'DIV', closest: () => ({}) })).toBe(true)
    expect(isTextTarget({ tagName: 'BUTTON', closest: () => null })).toBe(false)
    expect(isTextTarget(null)).toBe(false)
  })
  it('isMac', () => {
    expect(isMac({ userAgentData: { platform: 'macOS' } })).toBe(true)
    expect(isMac({ platform: 'MacIntel' })).toBe(true)
    expect(isMac({ platform: 'Win32' })).toBe(false)
    expect(isMac({ userAgentData: { platform: 'Linux' }, platform: 'MacIntel' })).toBe(false)
  })
  it("help rows come in the terminal app's order", () => {
    const block = rust.slice(rust.indexOf('pub const KEYS'), rust.indexOf('];', rust.indexOf('pub const KEYS')))
    const order = [...block.matchAll(/\(\s*"([^"]+)",/g)].map((m) => m[1])
    order.splice(order.indexOf('enter') + 1, 0, 'shift-enter')
    const web = KEY_HELP.map((r) => r.label).filter((l) => order.includes(l))
    expect(web.length).toBeGreaterThan(20)
    expect(web).toEqual(order.filter((l) => web.includes(l)))
  })
  it('help lists exactly the bound keys', () => {
    const helped = (mac: boolean) => new Set(helpFor(mac).flatMap((r) => r.keys))
    const bound = (mac: boolean) =>
      new Set(BINDINGS.filter((b) => b.mac === undefined || b.mac === mac).map((b) => b.key))
    expect(helped(true)).toEqual(bound(true))
    expect(helped(false)).toEqual(bound(false))
  })
})

describe('the layout keys', () => {
  const parts: [string, Part][] = [
    ['[', 'projects'],
    ['-', 'board'],
    ['=', 'agents'],
    [']', 'drawer'],
  ]
  it('[ - = ] hide or show a part and z zooms, on every part', () => {
    for (const focus of ['projects', 'board', 'agents', 'drawer'] as Part[]) {
      for (const [key, part] of parts) expect(keyAction(ev(key), ctx({ focus }))).toEqual({ name: 'Hide', part })
      expect(keyAction(ev('z'), ctx({ focus }))).toEqual({ name: 'Zoom' })
    }
  })
  it('not while typing, under an overlay, in the session or with the single-letter keys off', () => {
    for (const key of ['[', '-', '=', ']', 'z']) {
      expect(keyAction(ev(key), ctx({ typing: true }))).toBeNull()
      expect(keyAction(ev(key), ctx({ overlay: true }))).toBeNull()
      expect(keyAction(ev(key), ctx({ inSession: true }))).toBeNull()
      expect(keyAction(ev(key), ctx({ singleKeys: false }))).toBeNull()
    }
  })
})

describe('part focus off macOS', () => {
  it('Alt-h/j/k/l move the part focus; on macOS they are not bound', () => {
    expect(keyName(ev('h', { altKey: true }, 'KeyH'), false)).toBe('Alt-h')
    expect(name(ev('h', { altKey: true }, 'KeyH'), { mac: false, focus: 'agents' })).toBe('FocusPart')
    expect(keyName(ev('h', { altKey: true }, 'KeyH'), true)).toBeNull()
    expect(keyName(ev('x', { altKey: true }, 'KeyX'), false)).toBeNull()
  })
})

describe('isKeyboardControl', () => {
  const el = (inDrawer: boolean, control: boolean, visible: boolean) => ({
    closest: (s: string) => (s === '.drawer' ? inDrawer : control) || null,
    matches: () => visible,
  })
  it('only a Tab-focused control of the details part', () => {
    expect(isKeyboardControl(el(true, true, true))).toBe(true)
    expect(isKeyboardControl(el(true, true, false))).toBe(false)
    expect(isKeyboardControl(el(false, true, true))).toBe(false)
    expect(isKeyboardControl(el(true, false, true))).toBe(false)
    expect(isKeyboardControl(null)).toBe(false)
  })
  it('a control the mouse focused does not count, though a key made it :focus-visible', () => {
    expect(isKeyboardControl(el(true, true, true), true)).toBe(false)
  })
})
