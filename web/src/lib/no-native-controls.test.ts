import { describe, expect, it } from 'vitest'

const files = import.meta.glob('../**/*.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>
const native = /<select\b|<datalist\b|type="(checkbox|radio|color|date|datetime-local|time|month|week|range)"/

describe('no native controls', () => {
  it('finds the svelte files', () => {
    expect(Object.keys(files).length).toBeGreaterThan(10)
  })
  for (const [file, src] of Object.entries(files)) {
    it(`${file} has none`, () => {
      expect(native.test(src), file).toBe(false)
    })
  }
})
