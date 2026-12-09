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
