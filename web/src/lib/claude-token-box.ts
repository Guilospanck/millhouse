import { claudeTokenWarns } from './toasts'
import { cleanToken } from './token'
import type { RunnerStatus } from './types'

/** The texts of the terminal app's Claude token box (src/tui/claude_token_box.rs). */
export const SETUP_COMMAND = 'claude setup-token'
export const HOW = 'On this computer run claude setup-token, then paste the token it prints.'
export const CHECKING = 'checking the token…'
export const STORED = 'token stored · agents go on'
export const CLAUDE_PROVIDER = 'claude-code'

/** The provider the box is about: the first one warned of, else `claude-code` (`ClaudeTokenBox::open`). */
export function providerOf(status: RunnerStatus | null): string {
  const tokens = status?.claude_tokens ?? {}
  return Object.entries(tokens).find(([, h]) => claudeTokenWarns(h))?.[0] ?? CLAUDE_PROVIDER
}

/** `ok`, `bad`, `unknown`, or `not checked yet` (`state_word`). */
export function stateWord(status: RunnerStatus | null, provider: string): string {
  return status?.claude_tokens?.[provider]?.state ?? 'not checked yet'
}

/** The last check's reason, once one finished (`reason`). */
export function reasonOf(status: RunnerStatus | null, provider: string): string | null {
  const h = status?.claude_tokens?.[provider]
  return h && h.checked_at && h.reason ? h.reason : null
}

/** The line when this page shows another computer's board: its token is pasted there (`elsewhere`). */
export function elsewhere(computer: string): string {
  return `This is ${computer}'s board: paste its token on ${computer} (its terminal app or web page).`
}

/** What a store (`stored`) or a check answered, as the terminal app words it (`done`). */
export function resultText(stored: boolean, h: { state: string; reason: string }): { text: string; failed: boolean } {
  if (stored) {
    if (h.state === 'ok') return { text: STORED, failed: false }
    if (h.state === 'bad') return { text: `token stored, but Claude does not accept it: ${h.reason}`, failed: true }
    return { text: `token stored · the check could not tell: ${h.reason}`, failed: false }
  }
  if (h.state === 'ok') return { text: 'ok · agents go on', failed: false }
  return { text: `${h.state}: ${h.reason}`, failed: false }
}

/** The text to send: whitespace and box-drawing characters dropped (a token has none), or null when empty. */
export function tokenToSend(field: string): string | null {
  const t = cleanToken(field)
  return t === '' ? null : t
}

/** An error's text for the box. The server never echoes the token; this also drops it if it did. */
export function errorText(e: unknown, token: string): string {
  const m = e instanceof Error ? e.message : 'the token could not be stored'
  const t = cleanToken(token)
  return t ? m.split(t).join('…') : m
}
