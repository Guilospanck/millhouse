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
