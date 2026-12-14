import { apiPath } from './computer'
import { ticketPath } from './ids'
import { createSseParser } from './sse'
import { getToken } from './token'
import { toApi, type ImageNote, type PendingImage } from './images'
import type { Chat, ImageIn, LiveEvent, MessageReply, Mode, Status } from './types'

/** The most rows kept; older ones are dropped. */
export const MAX_ROWS = 2000

type ToolResult = Extract<LiveEvent, { kind: 'tool_result' }>
type StepEvent = Extract<LiveEvent, { kind: 'step' }>

export interface LiveRow {
  event: LiveEvent
  /** 1 for a sub-agent's event, else 0. */
  depth: 0 | 1
  /** The result of a `tool` row, once it arrives. */
  result?: ToolResult
}

/** A sub-agent the main agent started with an `Agent` or `Task` call. */
export interface Sub {
  /** The id of the call that started it. */
  id: string
  label: string
  state: 'working' | 'done' | 'failed'
  /** The sub-agent's own id, from its result; the target of a message to it. */
  agentId?: string
  toolCalls: number
  /** Viewer clock, ms: when the call was seen and when its result was. */
  start: number
  end: number | null
}

export interface LiveState {
  /** Rows of every step shown, a `step` row between steps. */
  rows: LiveRow[]
  /** The highest `seq` seen in this step; the `after` of a reconnect. */
  lastSeq: number
  /** The latest `step` event: which step the rows belong to. */
  step: StepEvent | null
  /** Why the ticket is waiting, until the next event. */
  waiting: string | null
  subs: Sub[]
  /** Viewer clock, ms, of the first event, and of the step's end while it is over. */
  mainStart: number | null
  mainEnd: number | null
  /** `null` before any Claude step: main has no state yet and is not listed. */
  mainState: 'working' | 'done' | 'failed' | null
  /** Events of a saved transcript arrive in a burst: no time is real. */
  untimed: boolean
  /** Rows ever added (a result that joins its tool adds none); the send point of a message. */
  added: number
}

const WAITING: Record<string, string> = {
  question: 'Waiting for your answer.',
  usage_limit: 'Waiting: the Claude usage limit was reached.',
  claude_token: 'Waiting for a new Claude token.',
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

export const emptyLive = (untimed = false): LiveState => ({
  rows: [],
  lastSeq: 0,
  step: null,
  waiting: null,
  subs: [],
  mainStart: null,
  mainEnd: null,
  mainState: null,
  untimed,
  added: 0,
})

const isSubAgentTool = (tool: string) => tool === 'Agent' || tool === 'Task'

/** The agents' side of one event: sub-agents seen, their states, the main agent's. */
function track(state: LiveState, e: LiveEvent, now: number): LiveState {
  const next = { ...state, mainStart: state.mainStart ?? now }
  switch (e.kind) {
    case 'step':
      // only a Claude step runs main; `prepare` and the checks leave it as it was
      return e.claude ? { ...next, mainState: 'working', mainEnd: null } : next
    case 'user':
      return { ...next, mainState: 'working', mainEnd: null }
    case 'tool':
      if (e.parent === null && state.mainState === null) next.mainState = 'working'
      if (e.parent === null && isSubAgentTool(e.tool) && !state.subs.some((s) => s.id === e.id)) {
        const d = e.description?.trim()
        const label = d ? d : `sub-agent ${state.subs.length + 1}`
        return { ...next, subs: [...state.subs, { id: e.id, label, state: 'working', toolCalls: 0, start: now, end: null }] }
      }
      if (e.parent !== null && state.subs.some((s) => s.id === e.parent)) {
        return { ...next, subs: state.subs.map((s) => (s.id === e.parent ? { ...s, toolCalls: s.toolCalls + 1 } : s)) }
      }
      return next
    case 'tool_result':
      if (!state.subs.some((s) => s.id === e.for)) return next
      return {
        ...next,
        subs: state.subs.map((s) =>
          s.id === e.for ? { ...s, state: e.ok ? 'done' : 'failed', end: now, agentId: e.agent_id ?? s.agentId } : s,
        ),
      }
    case 'end':
      return {
        ...next,
        subs: state.subs.map((s) => (s.state === 'working' ? { ...s, state: 'done', end: now } : s)),
        mainState: e.outcome === 'success' ? 'done' : 'failed',
        mainEnd: now,
      }
    default:
      return next
  }
}

/** An entry of the agents column. */
export interface AgentItem {
  /** `main`, else the id of the call that started the sub-agent. */
  key: string
  label: string
  /** `stopped`: still working in a ticket the runner is not running. */
  state: 'working' | 'done' | 'failed' | 'stopped'
  /** The sub-agent's own id; a message can be sent to it only when this is known. */
  agentId?: string
  /** A running agent: time since its first event; a finished one: how long it took. `null` when no time is real. */
  tookMs: number | null
}

/** `main`, then each sub-agent, with the time of each. */
export function agentsOf(state: LiveState, now: number, running = true): AgentItem[] {
  const span = (start: number | null, end: number | null) => (state.untimed || start === null ? null : Math.max(0, (end ?? now) - start))
  const shown = (s: 'working' | 'done' | 'failed'): AgentItem['state'] => (s === 'working' && !running ? 'stopped' : s)
  return [
    ...(state.mainState === null ? [] : [{ key: 'main', label: 'main', state: shown(state.mainState), tookMs: span(state.mainStart, state.mainEnd) }]),
    ...state.subs.map((s) => ({ key: s.id, label: s.label, state: shown(s.state), agentId: s.agentId, tookMs: span(s.start, s.end) })),
  ]
}

/** `38s`, `2m14s`. */
export function took(ms: number): string {
  const s = Math.floor(ms / 1000)
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`
}

/** The right side of the live header: `step i/N · try a · time · $cost`, what is known. */
export function headerRight(step: StepEvent | null, tookMs: number | null, cost: number | null): string {
  const parts: string[] = []
  if (step) parts.push(`${step.name} ${step.index}/${step.total}`, `try ${step.attempt}`)
  if (tookMs !== null) parts.push(took(tookMs))
  if (cost !== null && cost > 0) parts.push(`$${cost.toFixed(2)}`)
  return parts.join(' · ')
}

/**
 * The steering banner of a step, the same three lines the server's `steering_line` gives:
 * while the owner steers, or while a step waits for `/next` because "ask before each step"
 * is on. `null` when there is none.
 */
export function steeringText(step: StepEvent | null): string | null {
  if (!step) return null
  const ready = step.ready ?? null
  if (step.steering) return ready !== null ? `◆ you're steering · step ${step.index} ready: ${ready}` : "◆ you're steering"
  if (ready !== null && step.held) return `◆ step ${step.index} ready: ${ready} · /next to start it`
  return null
}

/** What to tell the owner about a message that went in, when it did not simply go in. */
export function messageNotice(reply: MessageReply): string | null {
  return reply.status === 'held' ? 'held: it will be typed when the agent stops' : null
}

/** A message the owner sent that the transcript has not shown yet. */
export interface SentMsg {
  text: string
  /** The images it carried. */
  images?: ImageNote[]
  /** Viewer clock, ms. */
  at: number
  /** The sub-agent it is for: its label and its agent id. */
  to?: string
  agent?: string
  /** `LiveState.added` when it was sent: only later rows can be its replay. */
  after: number
}

/** The sends of a stream that starts over: its rows begin again, so every send point goes back to the start. */
export const restartSends = (sent: SentMsg[]): SentMsg[] => sent.map((m) => ({ ...m, after: 0 }))

/** The first line of a follow-up run or a message typed to the session, before the owner's text. */
const OWNER_LINE = 'The owner sent you a message after your work ended: '

/**
 * The sent messages whose replay has not arrived. A message is replayed by a user row that
 * arrived after it was sent, with the same text and the same target; each row clears at
 * most one message. A message that started a run is replayed inside the step's first line.
 */
export function pendingSent(state: LiveState, sent: SentMsg[]): SentMsg[] {
  const base = state.added - state.rows.length
  const firstOwner = new Set<number>()
  let owner = false
  state.rows.forEach((r, i) => {
    if (r.event.kind === 'step') owner = r.event.first_line === 'owner'
    else if (r.event.kind === 'user' && owner) {
      firstOwner.add(i)
      owner = false
    }
  })
  const used = new Set<number>()
  return sent.filter((m) => {
    const i = state.rows.findIndex((r, k) => {
      const e = r.event
      if (e.kind !== 'user' || used.has(k) || base + k < m.after) return false
      if ((e.to?.agent ?? undefined) !== m.agent) return false
      return e.text === m.text || (!m.agent && firstOwner.has(k) && e.text.startsWith(OWNER_LINE) && e.text.includes(m.text))
    })
    if (i < 0) return true
    used.add(i)
    return false
  })
}

/** `HH:MM` of a time in the viewer's own time zone; `null` for no time or a bad one. */
export function hhmm(at: string | number | undefined): string | null {
  if (at === undefined) return null
  const d = new Date(at)
  if (Number.isNaN(d.getTime())) return null
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

/** The indexes of the rows that are a step's prompt: the first user row of a step whose first line is the prompt. */
export function promptRows(rows: LiveRow[]): Set<number> {
  const out = new Set<number>()
  let prompt = false
  rows.forEach((r, i) => {
    if (r.event.kind === 'step') prompt = r.event.first_line === 'prompt'
    else if (r.event.kind === 'user' && prompt) {
      out.add(i)
      prompt = false
    }
  })
  return out
}

/**
 * The status line of an owner's message: `queued` (the runner holds it) and `sent` (not
 * replayed yet) come from the caller; a replayed one is `read`, or for a message to a
 * sub-agent `read by main`, then `forwarded` by a later `SendMessage` to that agent (one
 * forward each), or `not forwarded` once the step has ended first.
 */
export function messageStatus(row: LiveRow, rows: LiveRow[], sent = false, queued = false): string {
  if (queued) return 'queued'
  if (sent) return 'sent'
  const e = row.event
  if (e.kind !== 'user' || !e.to) return 'read'
  let status = 'read by main'
  const waiting: { row: LiveRow; agent: string }[] = []
  for (const r of rows) {
    const x = r.event
    if (r.depth !== 0) continue
    if (x.kind === 'user' && x.to) {
      waiting.push({ row: r, agent: x.to.agent })
      if (r === row) status = 'read by main'
    } else if (x.kind === 'tool' && x.tool === 'SendMessage' && x.to) {
      const i = waiting.findIndex((w) => w.agent === x.to)
      if (i >= 0) {
        if (waiting[i].row === row) status = 'forwarded'
        waiting.splice(i, 1)
      }
    } else if (x.kind === 'end') {
      for (const w of waiting) if (w.row === row) status = 'not forwarded'
      waiting.length = 0
    }
  }
  return status
}

export type Hint = { kind: 'send' | 'choose' | 'answer' | 'refused'; text: string }

/**
 * What a message typed now would do (spec 2), from the ticket's status, its latest step,
 * its chat (the runner's), the chosen mode and the sub-agent chosen. Mirrors `input_hint`
 * in `src/tui/view.rs`; `tests/fixtures/input-line.json` pins both. A target counts only
 * while a Claude step runs and its agent id is known.
 */
export function inputHint(status: Status, step: StepEvent | null, chat: Chat | null, mode: Mode, target: AgentItem | null): Hint {
  const send = (text: string): Hint => ({ kind: 'send', text })
  const pending = !!chat?.start
  const afterStart = () => send('> queued: goes in after the follow-up starts')
  const whenRunStarts = () => send('> queued: goes in when the run starts')
  switch (status) {
    case 'done':
      return { kind: 'refused', text: 'the ticket is done; its worktree is gone' }
    case 'needs_you':
      return { kind: 'answer', text: '> answer the question' }
    case 'working':
      if (step && step.claude && step.job !== null) {
        const sub = target && target.key !== 'main' && target.agentId ? target : null
        return send(sub ? `> to ${sub.label} (via main)` : '> type to the agent')
      }
      if (step) return send(`> queued: goes in after "${step.name}"`)
      return pending ? afterStart() : whenRunStarts()
    default:
      if (pending) return afterStart()
      if (status === 'queued') return whenRunStarts()
      if (!chat?.session) return { kind: 'refused', text: 'no agent has worked on this ticket yet; queue it' }
      return { kind: 'choose', text: mode === 'quick' ? '> type to the session (tab: follow-up run)' : '> follow-up run (tab: type to the session)' }
  }
}

/** The latest step's separator and rows are never dropped by `MAX_ROWS` alone: older rows go first. */
const trim = (rows: LiveRow[]) => (rows.length > MAX_ROWS ? rows.slice(rows.length - MAX_ROWS) : rows)

/**
 * Add one event. Pure; `now` (ms) is the viewer's clock, for agent times. A `step` event
 * adds a separator row and starts the seq count over, except one for the step already
 * shown (the same job, or either one without a job: a reconnect while the ticket waits
 * has no job to send again), which only updates the step. A `seq` already seen is ignored
 * (a `seq` of 0 comes from a note the server makes itself: it is always shown and never
 * moves the cursor).
 */
export function applyEvent(state: LiveState, e: LiveEvent, now: number = Date.now()): LiveState {
  if (e.kind === 'step') {
    const s = state.step
    if (s && s.index === e.index && s.attempt === e.attempt && s.name === e.name && (e.job === null || s.job === null || e.job === s.job)) {
      return { ...state, step: { ...e, job: e.job ?? s.job }, waiting: null }
    }
    return { ...track(state, e, now), rows: trim([...state.rows, { event: e, depth: 0 }]), added: state.added + 1, lastSeq: 0, step: e, waiting: null }
  }
  if (e.kind === 'waiting') return { ...state, waiting: e.why }
  if (e.seq > 0 && e.seq <= state.lastSeq) return state
  const lastSeq = Math.max(state.lastSeq, e.seq)
  const depth = 'parent' in e && e.parent ? 1 : 0
  let rows: LiveRow[]
  let added = state.added
  const at = e.kind === 'tool_result' ? state.rows.findLastIndex((r) => r.event.kind === 'tool' && r.event.id === e.for && !r.result) : -1
  if (e.kind === 'tool_result' && at >= 0) {
    rows = state.rows.slice()
    rows[at] = { ...rows[at], result: e }
  } else {
    rows = trim([...state.rows, { event: e, depth }])
    added += 1
  }
  return { ...track(state, e, now), rows, added, lastSeq, waiting: null }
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
        const res = await doFetch(apiPath(`${ticketPath(id)}/live${query}`), {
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
  /** Images to send with the draft. */
  images: PendingImage[]
  sending: boolean
  error: string | null
}

/** Whether `text` has nothing left once control characters and blanks are removed, as the server checks. */
export const isBlank = (text: string): boolean =>
  // eslint-disable-next-line no-control-regex
  text.replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, '').trim() === ''

export const emptyComposer = (id: string): Composer => ({ id, draft: '', images: [], sending: false, error: null })

/**
 * Send the draft and its images (images alone are a message too). The reply only touches
 * the composer if it is still for the same ticket, and success clears the draft and the
 * images only if they are still the ones that were sent. Returns the server's reply on
 * success; on a refusal nothing is returned, the draft stays and the server's reason shows
 * as the composer's error.
 */
export async function submitDraft(
  get: () => Composer,
  set: (c: Composer) => void,
  send: (id: string, text: string, mode?: Mode, agent?: string, images?: ImageIn[]) => Promise<MessageReply>,
  opts: { mode?: Mode; agent?: string } = {},
): Promise<MessageReply | undefined> {
  const c = get()
  const text = isBlank(c.draft) ? '' : c.draft.trim()
  if ((text === '' && c.images.length === 0) || c.sending) return undefined
  set({ ...c, sending: true, error: null })
  try {
    const reply = await (c.images.length > 0
      ? send(c.id, text, opts.mode, opts.agent, toApi(c.images))
      : send(c.id, text, opts.mode, opts.agent))
    const now = get()
    if (now.id === c.id)
      set({
        ...now,
        sending: false,
        draft: now.draft === c.draft ? '' : now.draft,
        // images added while it was sent stay; the sent ones go
        images: now.images.filter((i) => !c.images.includes(i)),
      })
    return reply
  } catch (e) {
    const now = get()
    if (now.id === c.id) set({ ...now, sending: false, error: e instanceof Error ? e.message : String(e) })
    return undefined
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
