import { describe, expect, it } from 'vitest'
import css from '../app.css?raw'
import rust from '../../../src/tui/theme.rs?raw'
import { ANSI, CONTEXT_COLORS, TILES, contextColor, contrast, tileColor, tileLetter } from './theme'

function token(name: string): string {
  const root = css.match(/:root\s*{([^}]*)}/)![1]
  const m = root.match(new RegExp(`${name}:\\s*(#[0-9a-fA-F]{6})`))
  if (!m) throw new Error(`token ${name} missing`)
  return m[1]
}

describe('theme', () => {
  it('tileColor matches the TUI', () => {
    expect(tileColor('kestrel')).toBe('#ff9e64')
    expect(tileColor('bob')).toBe('#7aa2f7')
    expect(tileColor('larkspur')).toBe('#ff9e64')
    expect(tileColor('millhouse')).toBe('#ff9e64')
    expect(TILES.includes(tileColor(''))).toBe(true)
  })

  it('contextColor matches the TUI and is not orange', () => {
    expect(contextColor('personal')).toBe('#7aa2f7')
    expect(contextColor('work')).toBe('#9ece6a')
    expect(contextColor('other')).toBe('#f2f4f8')
    expect(rust).toContain('pub const CONTEXT_PERSONAL: u32 = 0x7aa2f7;')
    expect(rust).toContain('pub const CONTEXT_WORK: u32 = 0x9ece6a;')
    for (const c of Object.values(CONTEXT_COLORS)) expect(c).not.toBe('#ff9e64')
  })

  it('tileLetter', () => {
    expect(tileLetter('kestrel')).toBe('K')
    expect(tileLetter('')).toBe('?')
    expect(tileLetter(null)).toBe('?')
  })

  it('contrast', () => {
    expect(contrast('#ffffff', '#000000')).toBeCloseTo(21, 1)
    expect(contrast('#7d7d7d', '#161616')).toBeLessThan(4.5)
  })

  it('text tokens meet 4.5:1', () => {
    const bg = token('--bg')
    for (const n of ['--text', '--bright', '--faint', '--needs', '--you', '--work', '--review', '--done', '--fail', '--code']) {
      expect(contrast(token(n), bg), n).toBeGreaterThanOrEqual(4.5)
    }
    expect(token('--faint-line')).toBe('#5c5c5c')
  })
})

describe('ANSI', () => {
  it('keeps dark text readable on every colour, as tmux draws its status bar', () => {
    for (const [name, c] of Object.entries(ANSI)) {
      if (name === 'black' || name === 'brightBlack') continue
      expect(contrast(ANSI.black, c), name).toBeGreaterThanOrEqual(4.5)
    }
  })
  it('keeps every colour readable as text on the page background', () => {
    for (const [name, c] of Object.entries(ANSI)) {
      if (name === 'black') continue
      expect(contrast(c, token('--bg')), name).toBeGreaterThanOrEqual(4.5)
    }
  })
})
