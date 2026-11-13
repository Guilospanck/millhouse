import { describe, expect, it } from 'vitest'
import { createSseParser } from './sse'

function collect() {
  const events: [string, string][] = []
  return { events, feed: createSseParser((n, d) => events.push([n, d])) }
}

describe('sse parser', () => {
  it('handles_chunks_split_anywhere', () => {
    const { events, feed } = collect()
    for (const c of ['eve', 'nt: chan', 'ged\nda', 'ta: x\n', '\n']) feed(c)
    expect(events).toEqual([['changed', 'x']])
  })
  it('handles_crlf', () => {
    const { events, feed } = collect()
    feed('event: changed\r\ndata: x\r\n\r\n')
    expect(events).toEqual([['changed', 'x']])
  })
  it('handles_several_events_in_one_chunk', () => {
    const { events, feed } = collect()
    feed('event: changed\ndata: a\n\nevent: other\ndata: b\n\nevent: changed\ndata: c\n\n')
    expect(events.map((e) => e[0])).toEqual(['changed', 'other', 'changed'])
  })
  it('ignores_keepalive_comments', () => {
    const { events, feed } = collect()
    feed(': keep-alive\n\n')
    feed(':\n\nevent: changed\ndata: x\n\n')
    expect(events).toEqual([['changed', 'x']])
  })
})
