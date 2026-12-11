import { describe, expect, it } from 'vitest'
import { answerChoice, answerKeysOn, answerText, askHint } from './question'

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

describe('answerChoice', () => {
  const base = { key: '2', ctrl: false, meta: false, alt: false, typing: false, blocked: false, choices: ['a', 'b', 'c'] }
  it('picks the choice a digit names', () => {
    expect(answerChoice(base)).toBe('b')
    expect(answerChoice({ ...base, key: '1' })).toBe('a')
  })
  it('is null for a digit past the choices, zero or a non-digit', () => {
    expect(answerChoice({ ...base, key: '4' })).toBeNull()
    expect(answerChoice({ ...base, key: '0' })).toBeNull()
    expect(answerChoice({ ...base, key: 'x' })).toBeNull()
    expect(answerChoice({ ...base, key: '12' })).toBeNull()
  })
  it('is null while typing, with a modifier, or when blocked (session, overlay)', () => {
    expect(answerChoice({ ...base, typing: true })).toBeNull()
    expect(answerChoice({ ...base, ctrl: true })).toBeNull()
    expect(answerChoice({ ...base, meta: true })).toBeNull()
    expect(answerChoice({ ...base, alt: true })).toBeNull()
    expect(answerChoice({ ...base, blocked: true })).toBeNull()
  })
  it('is null with no choices', () => {
    expect(answerChoice({ ...base, choices: [] })).toBeNull()
  })
})

describe('answerKeysOn', () => {
  it('needs the page keys, single-letter keys on and the details on screen', () => {
    const on = { pageKeys: true, singleKeys: true, detailsShown: true }
    expect(answerKeysOn(on)).toBe(true)
    expect(answerKeysOn({ ...on, detailsShown: false })).toBe(false)
    expect(answerKeysOn({ ...on, singleKeys: false })).toBe(false)
    expect(answerKeysOn({ ...on, pageKeys: false })).toBe(false)
  })
})
