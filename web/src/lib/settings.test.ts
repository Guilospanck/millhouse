import { describe, expect, it } from 'vitest'
import { SINGLE_KEYS, readSingleKeys, writeSingleKeys } from './settings'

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
