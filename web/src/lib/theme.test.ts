import { describe, expect, it } from 'vitest'
import css from '../app.css?raw'
import { TILES, contrast, tileColor, tileLetter } from './theme'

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
