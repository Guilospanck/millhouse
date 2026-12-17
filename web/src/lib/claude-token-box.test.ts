import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/claude_token_box.rs?raw'
import { CHECKING, elsewhere, errorText, HOW, providerOf, reasonOf, resultText, SETUP_COMMAND, STORED, stateWord, tokenToSend } from './claude-token-box'
import type { RunnerStatus } from './types'

const st = (tokens: RunnerStatus['claude_tokens']): RunnerStatus => ({ running: true, reason: null, claude_tokens: tokens })

describe('the Claude token box (as src/tui/claude_token_box.rs)', () => {
  it('says what the terminal app says', () => {
    for (const t of [HOW, CHECKING, STORED, SETUP_COMMAND]) expect(rust).toContain(`"${t}"`)
  })

  it('shows the provider warned of, its state and reason', () => {
    const s = st({
      'claude-code': { state: 'ok', checked_at: null, reason: '' },
      'claude-work': { state: 'unknown', checked_at: '2026-12-14T10:00:00Z', reason: 'no sandbox', warn: true },
    })
    expect(providerOf(s)).toBe('claude-work')
    expect(providerOf(null)).toBe('claude-code')
    expect(stateWord(s, 'claude-work')).toBe('unknown')
    expect(stateWord(null, 'claude-code')).toBe('not checked yet')
    expect(reasonOf(s, 'claude-work')).toBe('no sandbox')
    expect(reasonOf(s, 'claude-code')).toBeNull()
  })

  it('words a store and a check as the terminal app does', () => {
    expect(resultText(true, { state: 'ok', reason: 'OK' })).toEqual({ text: STORED, failed: false })
    expect(resultText(true, { state: 'bad', reason: '401' })).toEqual({ text: 'token stored, but Claude does not accept it: 401', failed: true })
    expect(resultText(true, { state: 'unknown', reason: 'x' })).toEqual({ text: 'token stored · the check could not tell: x', failed: false })
    expect(resultText(false, { state: 'ok', reason: 'OK' })).toEqual({ text: 'ok · agents go on', failed: false })
    expect(resultText(false, { state: 'bad', reason: '401' })).toEqual({ text: 'bad: 401', failed: false })
  })

  it('sends a trimmed token, never an empty one, and keeps it out of errors', () => {
    expect(tokenToSend('  tok-test \n')).toBe('tok-test')
    expect(tokenToSend(' \n')).toBeNull()
    expect(tokenToSend('pot\nat o')).toBe('potato')
    expect(tokenToSend(' po\u2502t \r\n at o ')).toBe('potato')
    expect(errorText(new Error('bad tok-test here'), ' tok-test ')).toBe('bad … here')
    expect(elsewhere('mini')).toBe("This is mini's board: paste its token on mini (its terminal app or web page).")
  })
})
