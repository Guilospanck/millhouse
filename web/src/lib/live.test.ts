import { describe, expect, it } from 'vitest'
import { applyEvent, emptyLive, MAX_ROWS } from './live'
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
    const result: LiveEvent = { kind: 'tool_result', seq: 2, for: 'x', parent: null, ok: true, head: 'out' }
    const s = run([tool(1, 'x'), result, text(3)])
    expect(s.rows).toHaveLength(2)
    expect(s.rows[0].result).toEqual(result)
    expect(s.lastSeq).toBe(3)
  })

  it('a_result_without_its_tool_gets_its_own_row', () => {
    const result: LiveEvent = { kind: 'tool_result', seq: 2, for: 'gone', parent: null, ok: false, head: '' }
    expect(run([result]).rows).toHaveLength(1)
  })

  it('a_subagent_event_is_indented_once', () => {
    const s = run([text(1, 'top'), text(2, 'inner', 'toolu_1')])
    expect(s.rows.map((r) => r.depth)).toEqual([0, 1])
  })

  it('a_step_event_resets_the_list', () => {
    const step: LiveEvent = { kind: 'step', index: 1, total: 3, name: 'agent', attempt: 1, job: null }
    const s = run([text(1), text(2), step, text(1, 'fresh')])
    expect(s.rows).toHaveLength(1)
    expect(s.step).toEqual(step)
    expect(s.lastSeq).toBe(1)
    // A second step event for the same step names the job.
    const named = applyEvent(s, { ...step, job: 'j1' })
    expect(named.step).toMatchObject({ job: 'j1' })
    expect(named.rows).toHaveLength(0)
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
