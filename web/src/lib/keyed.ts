/**
 * Something that is started for a set of key values and restarted only when one of them
 * changes (`Object.is`, by position).
 *
 * It exists for effects that own a connection. A `$effect` re-runs for every signal it
 * read, also when the value it reads from it is the same: the agents pane passes
 * `id={current.ticket}`, and `current` is a new object on every runner status poll (every
 * 5 s while a ticket is working), so a plain effect closed and reopened the session's
 * terminal on each poll. Calling `update` from the effect makes such a re-run a no-op.
 */
export class Keyed {
  private keys: readonly unknown[] | null = null
  private stopLast: void | (() => void) = undefined

  /** Starts with `keys`, unless it is running with the same ones; what `start` returns stops it. */
  update(keys: readonly unknown[], start: () => void | (() => void)): void {
    const prev = this.keys
    if (prev !== null && prev.length === keys.length && keys.every((v, i) => Object.is(v, prev[i]))) return
    this.stop()
    this.keys = keys
    this.stopLast = start()
  }

  stop(): void {
    const stop = this.stopLast
    this.stopLast = undefined
    this.keys = null
    stop?.()
  }
}
