import { describe, expect, it } from 'vitest'
import { answerText } from './question'

describe('answerText', () => {
  it('a choice wins over typed text', () => {
    expect(answerText('Use Postgres', 'something else')).toBe('Use Postgres')
  })
  it('trims typed text', () => {
    expect(answerText(null, '  yes, go on \n')).toBe('yes, go on')
  })
  it('is null when empty', () => {
    expect(answerText(null, '')).toBeNull()
    expect(answerText(null, '   \n ')).toBeNull()
  })
  it('is null when over 4000 characters', () => {
    expect(answerText(null, 'a'.repeat(4001))).toBeNull()
    expect(answerText(null, 'a'.repeat(4000))).toBe('a'.repeat(4000))
  })
})
