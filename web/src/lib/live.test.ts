import { describe, expect, it } from 'vitest'
import { applyEvent, emptyLive, followLive, MAX_ROWS, waitingText, canMessage, emptyComposer, submitDraft, isBlank, collapse, TODO_GLYPH, rowKey, stepKey, type Composer } from './live'
import type { LiveEvent } from './types'

const text = (seq: number, t = 't', parent: string | null = null): LiveEvent => ({
  kind: 'text',
  seq,
  parent,
  text: t,
})
const tool = (seq: number, id: string): LiveEvent => ({
  kind: 'tool',
  seq,
  id,
  parent: null,
  tool: 'Bash',
  summary: 'ls',
})
const run = (events: LiveEvent[]) => events.reduce(applyEvent, emptyLive())

describe('applyEvent', () => {
  it('events_append_in_order_and_duplicates_are_ignored', () => {
    const s = run([text(1, 'a'), text(2, 'b'), text(2, 'again'), text(1, 'old'), text(3, 'c')])
    expect(s.rows.map((r) => (r.event.kind === 'text' ? r.event.text : ''))).toEqual(['a', 'b', 'c'])
    expect(s.lastSeq).toBe(3)
  })

  it('a_seq_of_zero_is_never_seen_and_never_moves_the_cursor', () => {
    const note: LiveEvent = { kind: 'note', seq: 0, text: 'n' }
    const s = run([text(5), note, note])
    expect(s.rows).toHaveLength(3)
    expect(s.lastSeq).toBe(5)
  })

  it('a_result_attaches_to_its_tool', () => {
    const result: LiveEvent = { kind: 'tool_result', seq: 2, for: 'x', parent: null, ok: true, head: 'out', lines: 1 }
    const s = run([tool(1, 'x'), result, text(3)])
    expect(s.rows).toHaveLength(2)
    expect(s.rows[0].result).toEqual(result)
    expect(s.lastSeq).toBe(3)
  })

  it('a_result_without_its_tool_gets_its_own_row', () => {
    const result: LiveEvent = { kind: 'tool_result', seq: 2, for: 'gone', parent: null, ok: false, head: '', lines: 0 }
    expect(run([result]).rows).toHaveLength(1)
  })

  it('a_subagent_event_is_indented_once', () => {
    const s = run([text(1, 'top'), text(2, 'inner', 'toolu_1')])
    expect(s.rows.map((r) => r.depth)).toEqual([0, 1])
  })

  it('a_step_event_resets_the_list', () => {
    const step: LiveEvent = { kind: 'step', index: 1, total: 3, name: 'agent', attempt: 1, job: null, claude: false, first_line: 'prompt' }
    const s = run([text(1), text(2), step, text(1, 'fresh')])
    expect(s.rows).toHaveLength(1)
    expect(s.step).toEqual(step)
    expect(s.lastSeq).toBe(1)
    // A second step event for the same step names the job.
    const named = applyEvent(s, { ...step, job: 'j1', claude: false })
    expect(named.step).toMatchObject({ job: 'j1', claude: false })
    expect(named.rows).toHaveLength(0)
  })

  it('a_reconnect_while_the_step_waits_keeps_the_rows', () => {
    const step: LiveEvent = { kind: 'step', index: 2, total: 3, name: 'agent', attempt: 1, job: 'j1', claude: false, first_line: 'prompt' }
    const asked = applyEvent(run([step, text(1, 'which db?'), text(2)]), { kind: 'waiting', why: 'question' })
    // The reconnect while the ticket waits: the same step with no job.
    const again = applyEvent(asked, { ...step, job: null, claude: false })
    expect(again.rows).toHaveLength(2)
    expect(again.lastSeq).toBe(2)
    expect(again.step).toMatchObject({ job: 'j1', claude: false })
    // A step event that names a job starts over, and so does another try.
    expect(applyEvent(again, { ...step, job: 'j2' }).rows).toHaveLength(0)
    expect(applyEvent(again, { ...step, job: null, attempt: 2 }).rows).toHaveLength(0)
  })

  it('waiting_shows_until_the_next_event', () => {
    const s = applyEvent(run([text(1)]), { kind: 'waiting', why: 'question' })
    expect(s.waiting).toBe('question')
    expect(s.rows).toHaveLength(1)
    expect(applyEvent(s, text(2)).waiting).toBeNull()
  })

  it('the_list_is_capped', () => {
    const events = Array.from({ length: MAX_ROWS + 50 }, (_, i) => text(i + 1))
    const s = run(events)
    expect(s.rows).toHaveLength(MAX_ROWS)
    expect(s.rows[0].event).toMatchObject({ seq: 51 })
    expect(s.lastSeq).toBe(MAX_ROWS + 50)
  })
})

/** One scripted answer of the live route: a status, and the events of a 200 stream. */
type Answer = number | LiveEvent[]

function script(answers: Answer[]) {
  const urls: string[] = []
  const delays: number[] = []
  const fetch = ((url: string) => {
    urls.push(url)
    const a = answers.shift() ?? 404
    if (typeof a === 'number') return Promise.resolve(new Response(null, { status: a }))
    const body = a.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('')
    return Promise.resolve(new Response(body, { status: 200 }))
  }) as unknown as typeof globalThis.fetch
  return { urls, delays, fetch }
}

/** Follow until it stops; the delays are recorded and not waited. */
function follow(answers: Answer[]) {
  const s = script(answers)
  return new Promise<{ urls: string[]; delays: number[]; why: string }>((resolve) => {
    followLive('T-1', () => {}, {
      fetch: s.fetch,
      token: () => 'tok',
      delay: async (ms) => {
        s.delays.push(ms)
      },
      onStop: (why) => resolve({ urls: s.urls, delays: s.delays, why }),
    })
  })
}

describe('followLive', () => {
  const step: LiveEvent = { kind: 'step', index: 1, total: 2, name: 'agent', attempt: 1, job: 'j1', claude: false, first_line: 'prompt' }
  const note: LiveEvent = { kind: 'note', seq: 0, text: 'n' }

  it('reconnects_with_the_job_and_the_highest_seq', async () => {
    const r = await follow([[step, text(1), text(2), note], [text(3), note], 404])
    expect(r.urls).toEqual([
      '/api/tickets/T-1/live',
      '/api/tickets/T-1/live?job=j1&after=2',
      '/api/tickets/T-1/live?job=j1&after=3',
    ])
  })

  it('backs_off_on_errors_and_empty_streams_and_resets_after_an_event', async () => {
    const r = await follow([500, 500, [], 500, [], 500, 500, [step], 500, 404])
    expect(r.delays).toEqual([1000, 2000, 4000, 8000, 16000, 30000, 30000, 1000, 2000])
    expect(r.why).toBe('not_found')
  })

  it('stops_on_404_and_409', async () => {
    const a = await follow([404])
    expect([a.why, a.urls.length, a.delays.length]).toEqual(['not_found', 1, 0])
    const b = await follow([409])
    expect([b.why, b.urls.length, b.delays.length]).toEqual(['not_running', 1, 0])
  })

  it('stopping_during_a_delay_fetches_no_more', async () => {
    const s = script([500, 500, 500])
    let stop = () => {}
    let waited = 0
    stop = followLive('T-1', () => {}, {
      fetch: s.fetch,
      token: () => 'tok',
      delay: (_ms, signal) => {
        waited++
        stop()
        return new Promise((resolve) => signal.addEventListener('abort', () => resolve(), { once: true }))
      },
    })
    await new Promise((r) => setTimeout(r, 20))
    expect(waited).toBe(1)
    expect(s.urls).toHaveLength(1)
  })
})

describe('waitingText', () => {
  it('words a known reason', () => {
    expect(waitingText('slot')).toBe('Waiting for a free run slot.')
  })
  it("shows the runner's own reason as a sentence", () => {
    expect(waitingText('waiting for sandbox mh-p-app to finish being created')).toBe(
      'Waiting for sandbox mh-p-app to finish being created.',
    )
  })
  it('falls back for an empty reason', () => {
    expect(waitingText(' ')).toBe('Waiting.')
  })
})

describe('canMessage', () => {
  const step = (claude: boolean, job: string | null) =>
    ({ kind: 'step', index: 1, total: 2, name: 'x', attempt: 1, job, claude, first_line: 'prompt' }) as Extract<LiveEvent, { kind: 'step' }>
  it('canMessage only while a Claude step with a job runs', () => {
    expect(canMessage('working', step(true, 'j'))).toBe(true)
    expect(canMessage('needs_you', step(true, 'j'))).toBe(false)
    expect(canMessage('working', step(false, 'j'))).toBe(false)
    expect(canMessage('working', step(true, null))).toBe(false)
    expect(canMessage('working', null)).toBe(false)
  })
})

describe('submitDraft', () => {
  const setup = (id = 'A', draft = 'hi') => {
    let c: Composer = { ...emptyComposer(id), draft }
    return { get: () => c, set: (n: Composer) => (c = n) }
  }
  it('success clears only the text that was sent', async () => {
    const t = setup()
    await submitDraft(t.get, t.set, async () => {})
    expect(t.get()).toMatchObject({ draft: '', sending: false })
    const u = setup()
    await submitDraft(u.get, u.set, async () => u.set({ ...u.get(), draft: 'newer' }))
    expect(u.get()).toMatchObject({ draft: 'newer', sending: false })
  })
  it('a reply for an old ticket is ignored', async () => {
    const t = setup()
    await submitDraft(t.get, t.set, async () => t.set({ ...emptyComposer('B'), draft: 'hi' }))
    expect(t.get()).toEqual({ ...emptyComposer('B'), draft: 'hi' })
    const u = setup()
    await submitDraft(u.get, u.set, async () => {
      u.set(emptyComposer('B'))
      throw new Error('boom')
    })
    expect(u.get()).toEqual(emptyComposer('B'))
  })
  it('a draft of control characters only is not sent', async () => {
    const t = setup('A', ' \u001b\u0000\n\u0007')
    let sent = false
    await submitDraft(t.get, t.set, async () => {
      sent = true
    })
    expect(sent).toBe(false)
    expect(isBlank(' \u001b\t\u009f')).toBe(true)
    expect(isBlank('\u001ba')).toBe(false)
  })
  it('an error is kept and the draft stays', async () => {
    const t = setup()
    await submitDraft(t.get, t.set, async () => {
      throw new Error('no')
    })
    expect(t.get()).toMatchObject({ draft: 'hi', sending: false, error: 'no' })
  })
})

describe('collapse', () => {
  const head = Array.from({ length: 20 }, (_, i) => `l${i}`).join('\n')
  it('shows 3 lines and counts the rest', () => {
    expect(collapse(head, 25, false)).toEqual({ shown: ['l0', 'l1', 'l2'], more: 22 })
    const open = collapse(head, 25, true)
    expect(open.shown).toHaveLength(20)
    expect(open.more).toBe(5)
    expect(collapse('a\nb', 2, false)).toEqual({ shown: ['a', 'b'], more: 0 })
  })
  it('never counts below zero', () => {
    expect(collapse('a\nb\nc\nd', 1, false).more).toBe(0)
    expect(collapse('a\nb\nc\nd', 1, true).more).toBe(0)
    expect(collapse('', 0, false)).toEqual({ shown: [], more: 0 })
  })
})

describe('TODO_GLYPH', () => {
  it('todo glyphs', () => {
    expect(TODO_GLYPH).toEqual({ pending: '☐', in_progress: '◐', completed: '☑' })
  })
})

describe('expansion keys', () => {
  it('an expanded row stays expanded after rows are trimmed from the front', () => {
    const evs: LiveEvent[] = Array.from({ length: MAX_ROWS }, (_, i) => tool(i + 1, `t${i}`))
    let s = run(evs)
    const expanded: Record<string, boolean> = { t10: true }
    const open = () => s.rows.filter((r) => expanded[rowKey(r) ?? ''] === true).map((r) => rowKey(r))
    expect(open()).toEqual(['t10'])
    s = applyEvent(s, tool(MAX_ROWS + 1, 'new'))
    s = applyEvent(s, tool(MAX_ROWS + 2, 'new2'))
    expect(s.rows).toHaveLength(MAX_ROWS)
    expect(open()).toEqual(['t10'])
    for (let i = 0; i < 20; i++) s = applyEvent(s, tool(MAX_ROWS + 3 + i, `n${i}`))
    expect(open()).toEqual([])
  })
  it('a rebuilt step keeps its key', () => {
    const a = { kind: 'step', index: 1, total: 2, name: 'x', attempt: 1, job: 'j', claude: true, first_line: 'prompt' } as const
    expect(stepKey({ ...a, job: null })).toBe(stepKey(a))
    expect(stepKey({ ...a, attempt: 2 })).not.toBe(stepKey(a))
  })
})
describe('collapse of a cut result', () => {
  it('open keeps the unseen count', () => {
    expect(collapse('a\nb', 5, true)).toEqual({ shown: ['a', 'b'], more: 3 })
  })
})
