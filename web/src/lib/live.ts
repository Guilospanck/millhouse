import { createSseParser } from './sse'
import { getToken } from './token'
import type { LiveEvent, Status } from './types'

/** The most rows kept; older ones are dropped. */
export const MAX_ROWS = 2000

type ToolResult = Extract<LiveEvent, { kind: 'tool_result' }>
type StepEvent = Extract<LiveEvent, { kind: 'step' }>

export interface LiveRow {
  event: LiveEvent
  /** 1 for a subagent's event, else 0. */
  depth: 0 | 1
  /** The result of a `tool` row, once it arrives. */
  result?: ToolResult
}

export interface LiveState {
  rows: LiveRow[]
  /** The highest `seq` seen in this step; the `after` of a reconnect. */
  lastSeq: number
  /** The latest `step` event: which step the rows belong to. */
  step: StepEvent | null
  /** Why the ticket is waiting, until the next event. */
  waiting: string | null
}

const WAITING: Record<string, string> = {
  question: 'Waiting for your answer.',
  usage_limit: 'Waiting: the Claude usage limit was reached.',
  slot: 'Waiting for a free run slot.',
  starting: 'Starting.',
}

/** Why the ticket waits, as a sentence: a known reason, else the runner's own words. */
export function waitingText(why: string): string {
  const known = WAITING[why]
  if (known) return known
  const t = why.trim()
  if (!t) return 'Waiting.'
  const s = t[0].toUpperCase() + t.slice(1)
  return /[.!?]$/.test(s) ? s : `${s}.`
}

/** Whether the ticket can be typed to: its Claude step is running with a job. */
export function canMessage(status: Status, step: StepEvent | null): boolean {
  return status === 'working' && !!step && step.claude && step.job !== null
}

export const emptyLive = (): LiveState => ({ rows: [], lastSeq: 0, step: null, waiting: null })

/**
 * Add one event. Pure. A `step` event starts over, except one with no job for the step
 * already shown (a reconnect while the ticket waits: the server has nothing to send
 * again, so the rows of the job that ran stay). A `seq` already seen is ignored (a `seq`
 * of 0 comes from a note the server makes itself: it is always shown and never moves the
 * cursor).
 */
export function applyEvent(state: LiveState, e: LiveEvent): LiveState {
  if (e.kind === 'step') {
    const s = state.step
    if (e.job === null && s && s.index === e.index && s.attempt === e.attempt && s.name === e.name) {
      return { ...state, step: { ...e, job: s.job }, waiting: null }
    }
    return { rows: [], lastSeq: 0, step: e, waiting: null }
  }
  if (e.kind === 'waiting') return { ...state, waiting: e.why }
  if (e.seq > 0 && e.seq <= state.lastSeq) return state
  const lastSeq = Math.max(state.lastSeq, e.seq)
  const depth = 'parent' in e && e.parent ? 1 : 0
  let rows: LiveRow[]
  const at = e.kind === 'tool_result' ? state.rows.findLastIndex((r) => r.event.kind === 'tool' && r.event.id === e.for && !r.result) : -1
  if (e.kind === 'tool_result' && at >= 0) {
    rows = state.rows.slice()
    rows[at] = { ...rows[at], result: e }
  } else {
    rows = [...state.rows, { event: e, depth }]
    if (rows.length > MAX_ROWS) rows = rows.slice(rows.length - MAX_ROWS)
  }
  return { ...state, rows, lastSeq, waiting: null }
}

const MIN_BACKOFF_MS = 1000
const MAX_BACKOFF_MS = 30000

export interface FollowOptions {
  /** Called once with the reason when following stops for good (not for a retry). */
  onStop?: (why: 'unauthorized' | 'not_found' | 'not_running') => void
  /** Called on a connection change. */
  onConnection?: (connected: boolean) => void
  // Injection points for tests.
  fetch?: typeof fetch
  delay?: (ms: number, signal: AbortSignal) => Promise<void>
  token?: () => string | null
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const t = setTimeout(resolve, ms)
    signal.addEventListener('abort', () => (clearTimeout(t), resolve()), { once: true })
  })
}

/**
 * Follow ticket `id`'s live events, calling `onEvent` for each. EventSource cannot send
 * the Authorization header, so the stream is read with fetch. After an error it
 * reconnects with `job` and `after` from what it has seen, waiting 1 s, doubling to 30 s
 * (reset by a connection that delivered an event; a stream that ends at once does not). It stops on 401, 404 and 409. Returns a function that
 * stops it.
 */
export function followLive(id: string, onEvent: (e: LiveEvent) => void, opts: FollowOptions = {}): () => void {
  const ctrl = new AbortController()
  const doFetch = opts.fetch ?? ((...a: Parameters<typeof fetch>) => fetch(...a))
  const delay = opts.delay ?? sleep
  const tokenOf = opts.token ?? getToken
  let job: string | null = null
  let after = 0

  async function run(): Promise<void> {
    let backoff = MIN_BACKOFF_MS
    while (!ctrl.signal.aborted) {
      const token = tokenOf()
      if (!token) return opts.onStop?.('unauthorized')
      try {
        const query = job ? `?job=${encodeURIComponent(job)}&after=${after}` : ''
        const res = await doFetch(`/api/tickets/${encodeURIComponent(id)}/live${query}`, {
          headers: { Authorization: `Bearer ${token}`, Accept: 'text/event-stream' },
          signal: ctrl.signal,
        })
        if (res.status === 401) return opts.onStop?.('unauthorized')
        if (res.status === 404) return opts.onStop?.('not_found')
        if (res.status === 409) return opts.onStop?.('not_running')
        if (!res.ok || !res.body) throw new Error(`live: ${res.status}`)
        opts.onConnection?.(true)
        const feed = createSseParser((_name, data) => {
          let e: LiveEvent
          try {
            e = JSON.parse(data) as LiveEvent
          } catch {
            return
          }
          backoff = MIN_BACKOFF_MS
          if (e.kind === 'step') {
            job = e.job
            after = 0
          } else if ('seq' in e && e.seq > after) {
            after = e.seq
          }
          onEvent(e)
        })
        const reader = res.body.pipeThrough(new TextDecoderStream()).getReader()
        for (;;) {
          const { value, done } = await reader.read()
          if (done) break
          feed(value)
        }
      } catch {
        // aborted or failed: retry below
      }
      if (ctrl.signal.aborted) return
      opts.onConnection?.(false)
      await delay(backoff, ctrl.signal)
      backoff = Math.min(backoff * 2, MAX_BACKOFF_MS)
    }
  }

  void run()
  return () => ctrl.abort()
}

/** The message box's state, tied to the ticket it was made for. */
export interface Composer {
  id: string
  draft: string
  sending: boolean
  error: string | null
}

/** Whether `text` has nothing left once control characters and blanks are removed, as the server checks. */
export const isBlank = (text: string): boolean =>
  // eslint-disable-next-line no-control-regex
  text.replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, '').trim() === ''

export const emptyComposer = (id: string): Composer => ({ id, draft: '', sending: false, error: null })

/**
 * Send the draft. The reply only touches the composer if it is still for the same ticket,
 * and success clears the draft only if it is still the text that was sent.
 */
export async function submitDraft(
  get: () => Composer,
  set: (c: Composer) => void,
  send: (id: string, text: string) => Promise<unknown>,
): Promise<void> {
  const c = get()
  const text = c.draft.trim()
  if (isBlank(text) || c.sending) return
  set({ ...c, sending: true, error: null })
  try {
    await send(c.id, text)
    const now = get()
    if (now.id === c.id) set({ ...now, sending: false, draft: now.draft === c.draft ? '' : now.draft })
  } catch (e) {
    const now = get()
    if (now.id === c.id) set({ ...now, sending: false, error: e instanceof Error ? e.message : String(e) })
  }
}

/** Lines of tool output shown while collapsed. */
const COLLAPSED_LINES = 3

/**
 * The lines of a result to draw and how many more there are. `head` is the lines the
 * server kept, `lines` the whole count. Closed shows the first 3; open shows all of `head`.
 */
export function collapse(head: string, lines: number, open: boolean): { shown: string[]; more: number } {
  const all = head === '' ? [] : head.split('\n')
  const shown = open ? all : all.slice(0, COLLAPSED_LINES)
  return { shown, more: Math.max(0, lines - shown.length) }
}

/** The glyph drawn before a todo, by status. */
export const TODO_GLYPH: Record<string, string> = { pending: '☐', in_progress: '◐', completed: '☑' }

/** A stable key for a tool row, kept when older rows are trimmed from the front. */
export function rowKey(row: LiveRow): string | null {
  return row.event.kind === 'tool' ? row.event.id : null
}

/** The key of a step: the same for a reconnect that rebuilds its object. */
export function stepKey(step: StepEvent | null): string {
  return step ? `${step.index}:${step.attempt}:${step.name}` : ''
}
