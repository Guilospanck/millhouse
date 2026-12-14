import { describe, expect, it } from 'vitest'
import { agentsOf, headerRight, restartSends, hhmm, pendingSent, type SentMsg, applyEvent, emptyLive, followLive, inputHint, MAX_ROWS, messageStatus, promptRows, waitingText, emptyComposer, submitDraft, isBlank, collapse, TODO_GLYPH, rowKey, stepKey, steeringText, messageNotice, type AgentItem, type Composer } from './live'
import type { Chat, LiveEvent, Mode, Status } from './types'
import inputLine from '../../../tests/fixtures/input-line.json'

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

const stepAt = (more: Partial<Extract<LiveEvent, { kind: 'step' }>> = {}): Extract<LiveEvent, { kind: 'step' }> => ({
  kind: 'step',
  index: 3,
  total: 5,
  name: 'tests',
  attempt: 1,
  job: 'j1',
  claude: true,
  first_line: 'prompt',
  ...more,
})

describe('steeringText', () => {
  it('steeringText matches the server copy', () => {
    expect(steeringText(stepAt({ steering: true, ready: 'tests' }))).toBe("◆ you're steering · step 3 ready: tests")
    expect(steeringText(stepAt({ steering: true }))).toBe("◆ you're steering")
    expect(steeringText(stepAt({ held: true, ready: 'tests' }))).toBe('◆ step 3 ready: tests · /next to start it')
    // neither: no banner; held with no step waiting: none either
    expect(steeringText(stepAt())).toBeNull()
    expect(steeringText(stepAt({ held: true }))).toBeNull()
    expect(steeringText(null)).toBeNull()
  })
})

describe('a step event told again', () => {
  it('does_not_make_the_ended_main_agent_work_again', () => {
    const s = run([stepAt(), { kind: 'end', seq: 1, turns: null, cost_usd: null, outcome: 'success' }, stepAt({ steering: true, ready: 'tests' })])
    expect(agentsOf(s, 0, false)[0].state).toBe('done')
    expect(s.step?.steering).toBe(true)
  })
})

describe('messageNotice', () => {
  it('says what a held message waits for and nothing for the others', () => {
    expect(messageNotice({ status: 'held' })).toBe('held: it will be typed when the agent stops')
    for (const status of ['sent', 'queued', 'started'] as const) expect(messageNotice({ status })).toBeNull()
  })
})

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

  it('a_sub_agent_event_is_indented_once', () => {
    const s = run([text(1, 'top'), text(2, 'inner', 'toolu_1')])
    expect(s.rows.map((r) => r.depth)).toEqual([0, 1])
  })

  it('steps keep earlier rows behind a separator', () => {
    const step: LiveEvent = { kind: 'step', index: 1, total: 3, name: 'agent', attempt: 1, job: 'j1', claude: true, first_line: 'prompt' }
    const next: LiveEvent = { ...step, index: 2, name: 'tests', job: 'j2', claude: false }
    const s = run([step, text(1, 'a'), text(2, 'b'), next, text(1, 'fresh')])
    expect(s.rows.map((r) => r.event.kind)).toEqual(['step', 'text', 'text', 'step', 'text'])
    expect(s.step).toEqual(next)
    // the seq cursor starts over with the step
    expect(s.lastSeq).toBe(1)
  })

  it('a step event for the step shown adds no separator and keeps the rows', () => {
    const step: LiveEvent = { kind: 'step', index: 2, total: 3, name: 'agent', attempt: 1, job: 'j1', claude: true, first_line: 'prompt' }
    const asked = applyEvent(run([step, text(1, 'which db?'), text(2)]), { kind: 'waiting', why: 'question' })
    // The reconnect while the ticket waits: the same step with no job.
    const again = applyEvent(asked, { ...step, job: null, first_line: 'owner' })
    expect(again.rows).toHaveLength(3)
    expect(again.lastSeq).toBe(2)
    expect(again.step).toMatchObject({ job: 'j1', claude: true })
    // The same job again (a reconnect that is told the step once more).
    expect(applyEvent(again, step).rows).toHaveLength(3)
    // Another job, or another try, is a new step.
    expect(applyEvent(again, { ...step, job: 'j2' }).rows).toHaveLength(4)
    expect(applyEvent(again, { ...step, job: null, attempt: 2 }).rows).toHaveLength(4)
  })

  it('a step event with no job and first_line owner is a step of its own', () => {
    const owner: LiveEvent = { kind: 'step', index: 1, total: 2, name: 'follow-up', attempt: 1, job: null, claude: true, first_line: 'owner' }
    const s = run([owner])
    expect(s.rows).toHaveLength(1)
    expect(s.step).toEqual(owner)
    expect(applyEvent(s, { ...owner, job: 'j9' }).step).toMatchObject({ job: 'j9' })
    expect(applyEvent(s, { ...owner, job: 'j9' }).rows).toHaveLength(1)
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
    followLive('bob/T-1', () => {}, {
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
      '/api/tickets/bob/T-1/live',
      '/api/tickets/bob/T-1/live?job=j1&after=2',
      '/api/tickets/bob/T-1/live?job=j1&after=3',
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
    stop = followLive('bob/T-1', () => {}, {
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
    expect(waitingText('claude_token')).toBe('Waiting for a new Claude token.')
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

describe('submitDraft', () => {
  const setup = (id = 'A', draft = 'hi') => {
    let c: Composer = { ...emptyComposer(id), draft }
    return { get: () => c, set: (n: Composer) => (c = n) }
  }
  it('success clears only the text that was sent', async () => {
    const t = setup()
    await submitDraft(t.get, t.set, async () => ({ status: 'sent' }))
    expect(t.get()).toMatchObject({ draft: '', sending: false })
    const u = setup()
    await submitDraft(u.get, u.set, async () => (u.set({ ...u.get(), draft: 'newer' }), { status: 'sent' }))
    expect(u.get()).toMatchObject({ draft: 'newer', sending: false })
  })
  it('a reply for an old ticket is ignored', async () => {
    const t = setup()
    await submitDraft(t.get, t.set, async () => (t.set({ ...emptyComposer('B'), draft: 'hi' }), { status: 'sent' }))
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
      return { status: 'sent' }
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
  it('images go with the draft, alone too, and are cleared once sent', async () => {
    const img = { name: 'a.png', media_type: 'image/png', data: 'iVBORw0KGgo=', bytes: 8 }
    let c: Composer = { ...emptyComposer('A'), draft: '  ', images: [img] }
    const t = { get: () => c, set: (n: Composer) => (c = n) }
    const calls: unknown[][] = []
    await submitDraft(t.get, t.set, async (...a: unknown[]) => (calls.push(a), { status: 'sent' }), { mode: 'quick' })
    expect(calls).toEqual([['A', '', 'quick', undefined, [{ name: 'a.png', media_type: 'image/png', data: 'iVBORw0KGgo=' }]]])
    expect(t.get()).toMatchObject({ draft: '', images: [], sending: false })
    // A refusal keeps them.
    c = { ...emptyComposer('A'), draft: 'hi', images: [img] }
    await submitDraft(t.get, t.set, async () => {
      throw new Error('image 1: not valid base64')
    })
    expect(t.get()).toMatchObject({ images: [img], error: 'image 1: not valid base64' })
    // An image added while the send is in flight stays; only the sent ones go.
    const later = { ...img, name: 'b.png' }
    c = { ...emptyComposer('A'), draft: 'hi', images: [img] }
    await submitDraft(t.get, t.set, async () => (t.set({ ...t.get(), images: [...t.get().images, later] }), { status: 'sent' }))
    expect(t.get().images).toEqual([later])
    // Neither text nor images: nothing is sent.
    c = emptyComposer('A')
    await submitDraft(t.get, t.set, async () => {
      throw new Error('sent')
    })
    expect(t.get().error).toBeNull()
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

const stepEv = (over: Partial<Extract<LiveEvent, { kind: 'step' }>> = {}): Extract<LiveEvent, { kind: 'step' }> => ({
  kind: 'step',
  index: 1,
  total: 2,
  name: 'agent',
  attempt: 1,
  job: 'j1',
  claude: true,
  first_line: 'prompt',
  ...over,
})
const user = (seq: number, t: string, to?: { agent: string; name: string }): LiveEvent => ({ kind: 'user', seq, text: t, at: '2026-11-25T14:06:00Z', ...(to ? { to } : {}) })
const agentTool = (seq: number, id: string, description?: string, name = 'Agent'): LiveEvent => ({
  kind: 'tool',
  seq,
  id,
  parent: null,
  tool: name,
  summary: 'the prompt',
  ...(description !== undefined ? { description } : {}),
})
const result = (seq: number, id: string, ok = true, agent_id?: string): LiveEvent => ({ kind: 'tool_result', seq, for: id, parent: null, ok, head: 'done', lines: 1, ...(agent_id ? { agent_id } : {}) })

describe('inputHint', () => {
  const none: Chat = { session: false, queued: [], start: null }
  const hint = (status: Status, e: Partial<Extract<LiveEvent, { kind: 'step' }>> | null, chat: Chat | null, mode: Mode = 'follow_up', target: AgentItem | null = null) =>
    inputHint(status, e ? stepEv(e) : null, chat, mode, target)

  it('inputHint follows the ticket state', () => {
    expect(inputHint).toBeTypeOf('function')
    expect(fixtureCases.length).toBeGreaterThanOrEqual(20)
    for (const c of fixtureCases) {
      const entry = c.entry as { step: string; claude: boolean; job: string | null } | null
      const step = entry ? stepEv({ name: entry.step, claude: entry.claude, job: entry.job }) : null
      const t = c.target as { label: string; id: string | null } | null
      const target: AgentItem | null = t ? { key: 'sub', label: t.label, state: 'working', agentId: t.id ?? undefined, tookMs: null } : null
      const got = inputHint(c.status as Status, step, c.chat as unknown as Chat, c.mode as Mode, target)
      expect(got, c.name).toEqual(c.expect)
    }
  })

  it('says the exact texts of the spec', () => {
    expect(hint('working', { job: 'j' }, none)).toEqual({ kind: 'send', text: '> type to the agent' })
    expect(hint('working', { job: null, name: 'tests' }, none).text).toBe('> queued: goes in after "tests"')
    expect(hint('working', null, none).text).toBe('> queued: goes in when the run starts')
    expect(hint('queued', null, none).text).toBe('> queued: goes in when the run starts')
    expect(hint('in_review', null, { ...none, session: true }).text).toBe('> follow-up run (tab: type to the session)')
    expect(hint('in_review', null, { ...none, session: true }, 'quick').text).toBe('> type to the session (tab: follow-up run)')
    expect(hint('needs_you', null, none)).toEqual({ kind: 'answer', text: '> answer the question' })
    expect(hint('done', null, none)).toEqual({ kind: 'refused', text: 'the ticket is done; its worktree is gone' })
    expect(hint('backlog', null, null)).toEqual({ kind: 'refused', text: 'no agent has worked on this ticket yet; queue it' })
    const sub: AgentItem = { key: 'x', label: 'find auth code', state: 'working', agentId: 'a1', tookMs: null }
    expect(hint('working', { job: 'j' }, none, 'follow_up', sub).text).toBe('> to find auth code (via main)')
  })
})

describe('the prompt row', () => {
  it('the prompt row is folded only for first_line prompt', () => {
    const rows = (first: 'prompt' | 'owner') => run([stepEv({ first_line: first }), user(1, 'line1\nline2'), user(2, 'later')]).rows
    expect(promptRows(rows('prompt'))).toEqual(new Set([1]))
    expect(promptRows(rows('owner'))).toEqual(new Set())
    // a user row before any step is the owner's
    expect(promptRows(run([user(1, 'hi')]).rows)).toEqual(new Set())
    // each step folds its own first user row
    const two = run([stepEv(), user(1, 'p1'), stepEv({ index: 2, job: 'j2', first_line: 'owner' }), user(1, 'mine'), stepEv({ index: 3, job: 'j3' }), user(1, 'p3')])
    expect(promptRows(two.rows)).toEqual(new Set([1, 5]))
  })
})

describe('agentsOf', () => {
  it('agentsOf names sub-agents by description and gives their id', () => {
    const s = run([
      stepEv(),
      agentTool(1, 'h1', 'find auth code'),
      agentTool(2, 'h2', undefined, 'Task'),
      { kind: 'tool', seq: 3, id: 'g', parent: 'h1', tool: 'Grep', summary: 'x' },
      result(4, 'h1', true, 'a6f2fde616f365df0'),
      result(5, 'h2', false),
    ])
    const list = agentsOf(s, Date.now())
    expect(list.map((a) => [a.key, a.label, a.state, a.agentId])).toEqual([
      ['main', 'main', 'working', undefined],
      ['h1', 'find auth code', 'done', 'a6f2fde616f365df0'],
      ['h2', 'sub-agent 2', 'failed', undefined],
    ])
  })

  it('a running agent shows elapsed time; a finished one its took', () => {
    const s = [stepEv(), agentTool(1, 'h1', 'a'), result(2, 'h1', true, 'x1')].reduce<ReturnType<typeof emptyLive>>((st, e, i) => applyEvent(st, e, 1000 + i * 1000), emptyLive())
    const list = agentsOf(s, 11000)
    expect(list[0]).toMatchObject({ state: 'working', tookMs: 10000 })
    expect(list[1]).toMatchObject({ state: 'done', tookMs: 1000 })
    const ended = applyEvent(s, { kind: 'end', seq: 3, turns: 1, cost_usd: 0.1, outcome: 'success' }, 5000)
    expect(agentsOf(ended, 99000)[0]).toMatchObject({ state: 'done', tookMs: 4000 })
    expect(agentsOf(applyEvent(s, { kind: 'end', seq: 3, turns: 1, cost_usd: null, outcome: 'error' }, 5000), 99000)[0].state).toBe('failed')
  })

  it('a step that is not Claude does not make main work', () => {
    const prepare = stepEv({ name: 'prepare', claude: false, job: null })
    expect(agentsOf(run([prepare]), 0)).toEqual([])
    expect(agentsOf(run([prepare, { kind: 'note', seq: 1, text: 'n' } as LiveEvent, stepEv({ index: 2, name: 'check', claude: false, job: null })]), 0)).toEqual([])
    expect(agentsOf(run([prepare, stepEv({ index: 2 })]), 0).map((a) => [a.key, a.state])).toEqual([['main', 'working']])
  })

  it('a non-Claude step after the end leaves main as it was', () => {
    const end: LiveEvent = { kind: 'end', seq: 2, turns: 1, cost_usd: null, outcome: 'success' }
    const s = run([stepEv(), end, stepEv({ index: 2, name: 'check', claude: false, job: null })])
    expect(agentsOf(s, 0)[0].state).toBe('done')
    expect(agentsOf(run([stepEv(), end, stepEv({ index: 3 })]), 0)[0].state).toBe('working')
  })

  it('a working agent of a ticket the runner is not running is drawn stopped', () => {
    const s = run([stepEv(), agentTool(1, 'h1', 'a')])
    expect(agentsOf(s, 0, false).map((a) => a.state)).toEqual(['stopped', 'stopped'])
    expect(agentsOf(s, 0, true).map((a) => a.state)).toEqual(['working', 'working'])
    const ended = run([stepEv(), { kind: 'end', seq: 2, turns: 1, cost_usd: null, outcome: 'success' }])
    expect(agentsOf(ended, 0, false)[0].state).toBe('done')
  })

  it('a saved transcript has no times', () => {
    const s = [stepEv(), agentTool(1, 'h1', 'a')].reduce<ReturnType<typeof emptyLive>>((st, e) => applyEvent(st, e, 5), emptyLive(true))
    expect(agentsOf(s, 99).map((a) => a.tookMs)).toEqual([null, null])
  })

  it('a still-working sub-agent is done when the step ends', () => {
    const s = run([stepEv(), agentTool(1, 'h1', 'a'), { kind: 'end', seq: 2, turns: 1, cost_usd: null, outcome: 'success' }])
    expect(agentsOf(s, 0)[1].state).toBe('done')
  })
})

describe('messageStatus', () => {
  const to = { agent: 'a1', name: 'find auth code' }
  const send = (seq: number, id: string, target: string): LiveEvent => ({ kind: 'tool', seq, id, parent: null, tool: 'SendMessage', summary: 'x', to: target })
  const end: LiveEvent = { kind: 'end', seq: 9, turns: 1, cost_usd: null, outcome: 'success' }
  const status = (events: LiveEvent[], at = 1) => {
    const rows = run(events).rows
    return messageStatus(rows[at], rows, false, false)
  }

  it('message statuses: sent, read, read by main, forwarded, not forwarded, queued', () => {
    const rows = run([user(1, 'hi')]).rows
    expect(messageStatus(rows[0], rows, true, false)).toBe('sent')
    expect(messageStatus(rows[0], rows, false, true)).toBe('queued')
    expect(messageStatus(rows[0], rows, false, false)).toBe('read')
    expect(status([stepEv(), user(1, 'hi', to)])).toBe('read by main')
    expect(status([stepEv(), user(1, 'hi', to), send(2, 's1', 'a1')])).toBe('forwarded')
    expect(status([stepEv(), user(1, 'hi', to), send(2, 's1', 'other'), end])).toBe('not forwarded')
    // one forward each: a second message waits for its own SendMessage
    const two = [stepEv(), user(1, 'a', to), user(2, 'b', to), send(3, 's1', 'a1')]
    expect(status(two, 1)).toBe('forwarded')
    expect(status(two, 2)).toBe('read by main')
  })
})

describe('submitDraft with a mode and an agent', () => {
  it('submitDraft sends mode and agent', async () => {
    let c: Composer = { ...emptyComposer('A'), draft: ' hi ' }
    const calls: unknown[][] = []
    const reply = await submitDraft(
      () => c,
      (n) => (c = n),
      async (...a) => {
        calls.push(a)
        return { status: 'started' as const }
      },
      { mode: 'quick', agent: 'a1' },
    )
    expect(calls).toEqual([['A', 'hi', 'quick', 'a1']])
    expect(reply).toEqual({ status: 'started' })
    expect(c.draft).toBe('')
  })

  it('a refusal keeps the draft and shows the reason, with no reply', async () => {
    let c: Composer = { ...emptyComposer('A'), draft: 'hi' }
    const reply = await submitDraft(
      () => c,
      (n) => (c = n),
      async () => {
        throw new Error('the ticket is done; its worktree is gone')
      },
    )
    expect(reply).toBeUndefined()
    expect(c).toMatchObject({ draft: 'hi', error: 'the ticket is done; its worktree is gone' })
  })
})

const fixtureCases = inputLine as { name: string; status: string; entry: unknown; chat: unknown; mode: string; target: unknown; expect: { kind: string; text: string } }[]

describe('hhmm', () => {
  it('shows a time in the viewer own zone', () => {
    const d = new Date('2026-11-25T14:06:30Z')
    expect(hhmm('2026-11-25T14:06:30Z')).toBe(`${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`)
    expect(hhmm(undefined)).toBeNull()
    expect(hhmm('nope')).toBeNull()
  })
})

describe('headerRight', () => {
  it('shows step, try, time and cost', () => {
    const step = stepEv({ name: 'instruction', index: 5, total: 5 })
    expect(headerRight(step, 134000, 0.08)).toBe('instruction 5/5 · try 1 · 2m14s · $0.08')
    expect(headerRight(step, null, null)).toBe('instruction 5/5 · try 1')
    expect(headerRight(null, 5000, 1)).toBe('5s · $1.00')
    expect(headerRight(null, null, null)).toBe('')
    // no cost before anything is spent, as in the terminal app
    expect(headerRight(step, 5000, 0)).toBe('instruction 5/5 · try 1 · 5s')
  })
})

describe('pendingSent', () => {
  const sentAt = (state: ReturnType<typeof emptyLive>, text: string, over: Partial<SentMsg> = {}): SentMsg => ({ text, at: 0, after: state.added, ...over })
  const to = { agent: 'a1', name: 'find auth code' }

  it('a message shows as sent until its own row arrives, once', () => {
    let st = run([stepEv({ first_line: 'owner' }), user(1, 'earlier')])
    const m = sentAt(st, 'hi')
    expect(pendingSent(st, [m])).toEqual([m])
    st = applyEvent(st, user(2, 'hi'))
    expect(pendingSent(st, [m])).toEqual([])
  })

  it('the same text sent twice: each row clears one', () => {
    let st = run([stepEv(), user(1, 'prompt')])
    const a = sentAt(st, 'ok')
    const b = sentAt(st, 'ok')
    st = applyEvent(st, user(2, 'ok'))
    expect(pendingSent(st, [a, b])).toEqual([b])
    st = applyEvent(st, user(3, 'ok'))
    expect(pendingSent(st, [a, b])).toEqual([])
  })

  it('a row from before the send does not clear it, and a substring is not a match', () => {
    const st = run([stepEv(), user(1, 'ok then'), user(2, 'ok')])
    const m = sentAt(st, 'ok')
    expect(pendingSent(st, [m])).toEqual([m])
    const later = applyEvent(st, user(3, 'ok then'))
    expect(pendingSent(later, [m])).toEqual([m])
  })

  it('a relay and a main message with the same text are told apart', () => {
    let st = run([stepEv()])
    const main = sentAt(st, 'hi')
    const relay = sentAt(st, 'hi', { agent: 'a1', to: 'find auth code' })
    st = applyEvent(st, user(1, 'hi', to))
    expect(pendingSent(st, [main, relay])).toEqual([main])
    st = applyEvent(st, user(2, 'hi'))
    expect(pendingSent(st, [main, relay])).toEqual([])
  })

  it('rows trimmed from the front keep the send point', () => {
    let st = run(Array.from({ length: MAX_ROWS }, (_, i) => text(i + 1)))
    const m = sentAt(st, 'hi')
    st = applyEvent(st, user(MAX_ROWS + 1, 'hi'))
    expect(st.rows).toHaveLength(MAX_ROWS)
    expect(pendingSent(st, [m])).toEqual([])
  })

  it('a started follow-up carries the message after the owner line', () => {
    let st = run([])
    const m = sentAt(st, 'please add tests')
    st = [stepEv({ first_line: 'owner' }), user(1, 'The owner sent you a message after your work ended: please add tests\nMore rules.')].reduce((x, e) => applyEvent(x, e), st)
    expect(pendingSent(st, [m])).toEqual([])
  })
})

describe('restartSends', () => {
  it('a restarted stream puts every send point back to the start and changes nothing else', () => {
    const a: SentMsg = { text: 'a', at: 1, after: 7 }
    const b: SentMsg = { text: 'b', at: 2, to: 'x', agent: 'a1', after: 9 }
    const input = [a, b]
    expect(restartSends(input)).toEqual([{ ...a, after: 0 }, { ...b, after: 0 }])
    // pure: the sends it was given are untouched
    expect(input).toEqual([a, b])
    expect(restartSends([])).toEqual([])
  })
})
