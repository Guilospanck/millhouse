import { describe, expect, it } from 'vitest'
import { chooseComputer } from './computer'
import { subscribe, subscribeOverview, type EventsStatus } from './events'
import type { TicketMove } from './ids'

const enc = new TextEncoder()

function stream(chunks: string[]): Response {
  return new Response(
    new ReadableStream({
      start(c) {
        for (const ch of chunks) c.enqueue(enc.encode(ch))
        c.close()
      },
    }),
    { status: 200 },
  )
}
const unauthorized = () => new Response('{"error":"no"}', { status: 401 })
const fail = new Error('network')

type Step = Response | Error

function setup(steps: Step[]) {
  const delays: number[] = []
  const statuses: EventsStatus[] = []
  let changes = 0
  const moves: (TicketMove | null)[] = []
  let calls = 0
  let done!: () => void
  const finished = new Promise<void>((r) => (done = r))
  const unsub = subscribe((m) => {
    changes++
    moves.push(m)
  }, {
    token: () => 't',
    fetch: async () => {
      const s = steps[calls++]
      if (s instanceof Error) throw s
      return s
    },
    delay: async (ms) => {
      delays.push(ms)
    },
    onStatus: (s) => {
      statuses.push(s)
      if (s === 'unauthorized') done()
    },
  })
  return { moves, delays, statuses, finished, unsub, changes: () => changes, calls: () => calls }
}

describe('events subscribe', () => {
  it('401_stops_retrying_and_reports_error', async () => {
    const t = setup([unauthorized()])
    await t.finished
    expect(t.calls()).toBe(1)
    expect(t.delays).toEqual([])
    expect(t.statuses).toContain('unauthorized')
  })

  it('non_401_failure_retries_with_doubling_backoff_capped_at_30s', async () => {
    const t = setup([fail, fail, fail, fail, fail, fail, fail, unauthorized()])
    await t.finished
    expect(t.delays).toEqual([2000, 4000, 8000, 16000, 30000, 30000, 30000])
    expect(t.statuses).toContain('reconnecting')
  })

  it('backoff_resets_after_a_successful_connection', async () => {
    const t = setup([fail, fail, stream([]), fail, unauthorized()])
    await t.finished
    expect(t.delays).toEqual([2000, 4000, 2000, 4000])
  })

  it('connect_calls_onChange_once_and_each_event_once_more', async () => {
    const t = setup([stream(['event: changed\ndata: changed\n\n']), stream([]), unauthorized()])
    await t.finished
    // two connections, one changed event
    expect(t.changes()).toBe(3)
  })

  it('passes_the_move_or_null', async () => {
    const mv = '{"from":"a/T-0003","to":"b/T-0001"}'
    const t = setup([stream([`event: changed\ndata: ${mv}\n\n`, 'event: changed\ndata: changed\n\n']), unauthorized()])
    await t.finished
    expect(t.moves).toEqual([null, { from: 'a/T-0003', to: 'b/T-0001' }, null])
  })

  it('ignores_non_changed_events', async () => {
    const t = setup([stream(['event: other\ndata: x\n\n: keep\n\n']), unauthorized()])
    await t.finished
    expect(t.changes()).toBe(1)
  })

  it('unsubscribe_aborts', async () => {
    let signal: AbortSignal | undefined
    let calls = 0
    const unsub = subscribe(() => {}, {
      token: () => 't',
      fetch: (_u, init) =>
        new Promise<Response>((_res, rej) => {
          calls++
          signal = init?.signal ?? undefined
          signal?.addEventListener('abort', () => rej(new Error('aborted')))
        }),
      delay: async () => {},
    })
    await new Promise((r) => setTimeout(r, 0))
    unsub()
    await new Promise((r) => setTimeout(r, 0))
    expect(signal?.aborted).toBe(true)
    expect(calls).toBe(1)
  })
})

describe('subscribeOverview', () => {
  it('subscribeOverview reads the overview stream, not the relay', async () => {
    chooseComputer('mini')
    try {
      const urls: string[] = []
      const got: (string | null)[] = []
      let calls = 0
      let done!: () => void
      const finished = new Promise<void>((r) => (done = r))
      subscribeOverview((n) => got.push(n), {
        token: () => 't',
        fetch: async (u) => {
          urls.push(String(u))
          return calls++ === 0 ? stream(['event: computer\ndata: {"computer":"mini"}\n\n', ': keep\n\n', 'event: computer\ndata: nope\n\n']) : unauthorized()
        },
        delay: async () => {},
        onStatus: (s) => s === 'unauthorized' && done(),
      })
      await finished
      expect(urls).toEqual(['/api/overview/events', '/api/overview/events'])
      expect(got).toEqual([null, 'mini'])
    } finally {
      chooseComputer(null)
    }
  })
})
