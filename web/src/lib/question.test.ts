import { describe, expect, it } from 'vitest'
import { answerText, askHint } from './question'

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

describe('askHint', () => {
  it('counts the choices', () => {
    expect(askHint(0)).toBe('type an answer')
    expect(askHint(1)).toBe('press 1, or type')
    expect(askHint(2)).toBe('press 1 or 2, or type')
    expect(askHint(3)).toBe('press 1, 2 or 3, or type')
  })
})
