import { describe, expect, it } from 'vitest'
import { savedLines, rowText, toolchainsBox, toolchainsKey, selectedIds, parseIds, stateText, TOOLCHAINS_HINT } from './toolchains'
import type { ToolchainsInfo } from './types'

const info = (): ToolchainsInfo => ({
  project: 'bob',
  toolchains: [
    { id: 'zig', source: 'detected', found_in: ['build.zig.zon'], state: 'home' },
    { id: 'go', source: 'owner', state: 'home' },
  ],
  catalog: [
    { id: 'go', label: 'Go', install: 'home', markers: [] },
    { id: 'zig', label: 'Zig', install: 'home', markers: [] },
    { id: 'node', label: 'Node', install: 'home', markers: [] },
    { id: 'rust', label: 'Rust', install: 'image', markers: [] },
  ],
  context_image: 'claude-code:latest',
})

// The cases of src/tui/toolchains_box.rs tests.
describe('toolchains box', () => {
  it('rows follow the catalog and check the projects own', () => {
    const b = toolchainsBox(info())!
    expect(selectedIds(b)).toEqual(['go', 'zig'])
    expect(b.rows).toHaveLength(4)
    expect(b.contextImage).toBe('claude-code:latest')
    expect(b.image).toBeNull()
    expect(toolchainsBox({ ...info(), project: '' })).toBeNull()
    expect(toolchainsBox({ ...info(), catalog: [] })).toBeNull()
  })

  it('rows say state and where found', () => {
    const b = toolchainsBox(info())!
    expect(rowText(b.rows[0])).toBe('[x] Go       installs at the next run · set by you')
    expect(rowText(b.rows[1])).toBe('[x] Zig      installs at the next run · found in build.zig.zon')
    expect(rowText(b.rows[2])).toBe('[ ] Node')
  })

  it('keys move, toggle, save and cancel', () => {
    let b = toolchainsBox(info())!
    const press = (key: string) => {
      const r = toolchainsKey(b, key)
      b = r.box
      return r.out
    }
    press('j')
    press('j')
    expect(b.cursor).toBe(2)
    press(' ')
    expect(selectedIds(b)).toEqual(['go', 'zig', 'node'])
    press(' ')
    press('ArrowDown')
    press('ArrowDown')
    expect(b.cursor).toBe(3)
    press('ArrowUp')
    press('k')
    press('k')
    press('k')
    expect(b.cursor).toBe(0)
    press(' ')
    expect(selectedIds(b)).toEqual(['zig'])
    expect(press('Enter')).toEqual({ kind: 'save', ids: ['zig'] })
    expect(press('Escape')).toEqual({ kind: 'close' })
  })

  it('while saving only escape acts and a saved box closes on any key', () => {
    let b = toolchainsBox(info())!
    b = { ...b, phase: { kind: 'saving' } }
    expect(toolchainsKey(b, 'Enter').out).toEqual({ kind: 'none' })
    expect(toolchainsKey(b, ' ').out).toEqual({ kind: 'none' })
    expect(toolchainsKey(b, 'Escape').out).toEqual({ kind: 'close' })
    b = { ...b, phase: { kind: 'saved', lines: [] } }
    expect(toolchainsKey(b, 'x').out).toEqual({ kind: 'close' })
  })

  it('b opens the image box while editing and once saved', () => {
    let b = toolchainsBox(info())!
    expect(toolchainsKey(b, 'b').out).toEqual({ kind: 'image' })
    b = { ...b, phase: { kind: 'saved', lines: [] } }
    expect(toolchainsKey(b, 'b').out).toEqual({ kind: 'image' })
    b = { ...b, phase: { kind: 'saving' } }
    expect(toolchainsKey(b, 'b').out).toEqual({ kind: 'none' })
    expect(TOOLCHAINS_HINT).toBe('j/k move · space toggles · enter saves · b new image · esc cancels')
  })

  it('a save says what happens and when', () => {
    expect(savedLines({ next_run: ['go', 'zig'], needs_image: ['rust'], removed: ['node'] })).toEqual([
      'installs go, zig at the next run',
      'rust needs a new image: b to build it',
      'removed node (nothing is uninstalled)',
    ])
    expect(savedLines({})).toEqual(['nothing changed'])
  })

  it('state texts', () => {
    expect(stateText('suggested')).toBe('suggested: found in a subfolder; needs a new image')
    expect(stateText('unknown')).toBe('not checked yet')
  })

  it('server text is cleaned', () => {
    const i = info()
    i.catalog[0].label = 'G\u001b[31mo'
    expect(toolchainsBox(i)!.rows[0].label).not.toContain('\u001b')
  })
})

describe('the new project form line', () => {
  it('splits on commas and spaces, orders by the catalog and refuses unknown ids', () => {
    expect(parseIds('zig, go  go')).toEqual({ ids: ['go', 'zig'] })
    expect(parseIds(' ')).toEqual({ ids: [] })
    expect(parseIds('cobol')).toEqual({ error: expect.stringContaining('cobol') })
  })
})

describe('the runtime note', () => {
  it('shows the server\'s advice and nothing when there is none', () => {
    const base = toolchainsBox(info())
    expect(base?.note).toBeNull()
    const note = 'image builds need Docker or Podman running on this computer; it is not running\nstart it:\n`sudo systemctl enable --now docker` (Docker)\n`systemctl --user enable --now podman.socket` (Podman)'
    expect(toolchainsBox({ ...info(), runtime_note: note })?.note).toBe(note)
  })
})
