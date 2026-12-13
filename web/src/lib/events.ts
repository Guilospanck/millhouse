import { apiPath } from './computer'
import { createSseParser } from './sse'
import { parseMove, type TicketMove } from './ids'
import { getToken } from './token'

const MIN_BACKOFF_MS = 2000
const MAX_BACKOFF_MS = 30000

export type EventsStatus = 'connected' | 'reconnecting' | 'unauthorized'

export interface SubscribeOptions {
  /** Called on connection state changes; 'unauthorized' is terminal (no more retries). */
  onStatus?: (status: EventsStatus) => void
  // Injection points for tests.
  fetch?: typeof fetch
  delay?: (ms: number, signal: AbortSignal) => Promise<void>
  token?: () => string | null
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const t = setTimeout(resolve, ms)
    signal.addEventListener(
      'abort',
      () => {
        clearTimeout(t)
        resolve()
      },
      { once: true },
    )
  })
}

/**
 * Calls `onChange` (with the move, when a backlog ticket moved to another project, else null)
 * for every `changed` event from /api/events, and once on every (re)connection so changes made while the stream was down are picked up. EventSource
 * cannot send the Authorization header, so this reads the stream with fetch. On failure
 * it retries after 2 s, doubling up to 30 s (reset by a successful connection). A 401
 * stops it and reports 'unauthorized'. Returns a function that stops it.
 */
export function subscribe(onChange: (move: TicketMove | null) => void, opts: SubscribeOptions = {}): () => void {
  return follow(apiPath('/api/events'), (name, data) => name === 'changed' && onChange(parseMove(data)), () => onChange(null), opts)
}

/**
 * Calls `onComputer(name)` for every `computer` event of /api/overview/events (the computers
 * whose summary changed) and `onComputer(null)` on every (re)connection. The route is always
 * this Mac's own, never relayed to the computer shown. Backoff and 401 as `subscribe`.
 */
export function subscribeOverview(onComputer: (name: string | null) => void, opts: SubscribeOptions = {}): () => void {
  return follow(
    '/api/overview/events',
    (name, data) => {
      if (name !== 'computer') return
      try {
        const c = (JSON.parse(data) as { computer?: unknown }).computer
        if (typeof c === 'string') onComputer(c)
      } catch {
        // a malformed event: ignored
      }
    },
    () => onComputer(null),
    opts,
  )
}

/** One stream: reconnects with backoff, reports 401, hands every event and every connection on. */
function follow(
  path: string,
  onEvent: (name: string, data: string) => void,
  onOpen: () => void,
  opts: SubscribeOptions,
): () => void {
  const ctrl = new AbortController()
  const doFetch = opts.fetch ?? ((...a: Parameters<typeof fetch>) => fetch(...a))
  const delay = opts.delay ?? sleep
  const tokenOf = opts.token ?? getToken

  async function run(): Promise<void> {
    let backoff = MIN_BACKOFF_MS
    while (!ctrl.signal.aborted) {
      const token = tokenOf()
      if (!token) {
        opts.onStatus?.('unauthorized')
        return
      }
      try {
        const res = await doFetch(path, {
          headers: { Authorization: `Bearer ${token}`, Accept: 'text/event-stream' },
          signal: ctrl.signal,
        })
        if (res.status === 401) {
          opts.onStatus?.('unauthorized')
          return
        }
        if (!res.ok || !res.body) throw new Error(`events: ${res.status}`)
        backoff = MIN_BACKOFF_MS
        opts.onStatus?.('connected')
        onOpen()
        const feed = createSseParser(onEvent)
        const reader = res.body.pipeThrough(new TextDecoderStream()).getReader()
        for (;;) {
          const { value, done } = await reader.read()
          if (done) break
          feed(value)
        }
      } catch {
        // aborted or failed: fall through to the retry below
      }
      if (ctrl.signal.aborted) return
      opts.onStatus?.('reconnecting')
      await delay(backoff, ctrl.signal)
      backoff = Math.min(backoff * 2, MAX_BACKOFF_MS)
    }
  }

  void run()
  return () => ctrl.abort()
}
