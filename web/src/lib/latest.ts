/**
 * Wraps an async loader so only the newest call's outcome is delivered: the result or
 * error of a call that a later call has overtaken is dropped, so an old response can
 * never overwrite a newer one.
 */
export function latestWins<T>(
  load: () => Promise<T>,
  onValue: (value: T) => void,
  onError: (error: unknown) => void,
): () => Promise<void> {
  let latest = 0
  return async () => {
    const seq = ++latest
    try {
      const value = await load()
      if (seq === latest) onValue(value)
    } catch (e) {
      if (seq === latest) onError(e)
    }
  }
}
