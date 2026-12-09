import { describe, expect, it } from 'vitest'
import { cycleStep } from './cycle'

const v = ['urgent', 'high', 'normal', 'low'] as const

describe('cycleStep', () => {
  it('moves forward and wraps', () => {
    expect(cycleStep(v, 'high', 1)).toBe('normal')
    expect(cycleStep(v, 'low', 1)).toBe('urgent')
  })
  it('moves back and wraps', () => {
    expect(cycleStep(v, 'urgent', -1)).toBe('low')
  })
  it('an unknown current gives the first or last value', () => {
    expect(cycleStep(v, 'nope', 1)).toBe('urgent')
    expect(cycleStep(v, 'nope', -1)).toBe('low')
  })
})
