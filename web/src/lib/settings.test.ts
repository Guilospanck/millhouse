import { describe, expect, it } from 'vitest'
import { RECENT_PROJECT, SINGLE_KEYS, readRecentProject, readSingleKeys, writeRecentProject, writeSingleKeys } from './settings'

describe('single-letter keys setting', () => {
  it('reads on by default and off only for "off"', () => {
    expect(readSingleKeys(null)).toBe(true)
    expect(readSingleKeys({ getItem: () => null })).toBe(true)
    expect(readSingleKeys({ getItem: () => 'on' })).toBe(true)
    expect(readSingleKeys({ getItem: () => 'off' })).toBe(false)
  })
  it('counts a throwing store as on', () => {
    expect(
      readSingleKeys({
        getItem: () => {
          throw new Error('blocked')
        },
      }),
    ).toBe(true)
  })
  it('writes on / off and swallows throws', () => {
    const seen: string[][] = []
    const store = { setItem: (k: string, v: string) => void seen.push([k, v]) }
    writeSingleKeys(false, store)
    writeSingleKeys(true, store)
    expect(seen).toEqual([
      [SINGLE_KEYS, 'off'],
      [SINGLE_KEYS, 'on'],
    ])
    expect(() =>
      writeSingleKeys(false, {
        setItem: () => {
          throw new Error('full')
        },
      }),
    ).not.toThrow()
    expect(() => writeSingleKeys(true, null)).not.toThrow()
  })
})

describe('recent project', () => {
  it('reads null without a store, a value or when storage throws', () => {
    expect(readRecentProject(null)).toBeNull()
    expect(readRecentProject({ getItem: () => null })).toBeNull()
    expect(readRecentProject({ getItem: () => 'kestrel' })).toBe('kestrel')
    expect(
      readRecentProject({
        getItem: () => {
          throw new Error('blocked')
        },
      }),
    ).toBeNull()
  })
  it('writes the name and swallows throws', () => {
    const seen: string[][] = []
    writeRecentProject('kestrel', { setItem: (k: string, v: string) => void seen.push([k, v]) })
    expect(seen).toEqual([[RECENT_PROJECT, 'kestrel']])
    expect(() =>
      writeRecentProject('x', {
        setItem: () => {
          throw new Error('full')
        },
      }),
    ).not.toThrow()
  })
})
