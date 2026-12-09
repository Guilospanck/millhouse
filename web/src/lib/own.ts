/** Tickets this page changed itself, by id, and when (ms). Later code tells them from other clients' changes. */
export const touched = new Map<string, number>()

/** How long a change counts as ours. */
const KEEP_MS = 60_000

/** Note that this page changed ticket `id` now, and forget notes older than a minute. */
export function touch(id: string, now = Date.now()): void {
  touched.set(id, now)
  for (const [k, at] of touched) if (now - at > KEEP_MS) touched.delete(k)
}
