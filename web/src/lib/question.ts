/** The longest answer the server accepts, in characters. */
export const MAX_ANSWER_CHARS = 4000

/**
 * The text to send as an answer: the chosen button wins, otherwise the typed
 * text with its ends trimmed. Null when there is nothing to send or it is too long.
 */
export function answerText(choice: string | null, typed: string): string | null {
  const text = choice ?? typed.trim()
  if (text.length === 0 || [...text].length > MAX_ANSWER_CHARS) return null
  return text
}

/** The hint under the ask box: which number keys answer, by the choice count. */
export function askHint(n: number): string {
  if (n <= 0) return 'type an answer'
  const nums = Array.from({ length: n }, (_, i) => String(i + 1))
  const list = n === 1 ? nums[0] : `${nums.slice(0, -1).join(', ')} or ${nums[n - 1]}`
  return `press ${list}, or type`
}

/** The choice a 1 to 9 key answers, or null when the key is not for the ask box right now. */
export function answerChoice(k: {
  key: string
  ctrl: boolean
  meta: boolean
  alt: boolean
  /** Focus is in an input, textarea or terminal. */
  typing: boolean
  /** A session or an overlay has the keys. */
  blocked: boolean
  choices: string[]
}): string | null {
  if (k.typing || k.blocked || k.ctrl || k.meta || k.alt) return null
  if (!/^[1-9]$/.test(k.key)) return null
  return k.choices[Number(k.key) - 1] ?? null
}

/**
 * Whether the number keys may answer: the page has the keys (no session, overlay or
 * dialog), single-letter keys are on, and the details part is on screen, so the question
 * is in view (a zoomed board hides it while the drawer stays mounted).
 */
export function answerKeysOn(c: { pageKeys: boolean; singleKeys: boolean; detailsShown: boolean }): boolean {
  return c.pageKeys && c.singleKeys && c.detailsShown
}
