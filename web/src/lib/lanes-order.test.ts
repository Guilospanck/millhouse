import { describe, expect, it } from 'vitest'
import rust from '../../../src/tui/view/board.rs?raw'
import { laneCards, laneOf, LANES } from './board'
import type { Status, Ticket } from './types'

describe("the board's lanes are the terminal app's", () => {
  it('six lanes in its order and words; blocked shares needs you (lane_of)', () => {
    expect(LANES.map((l) => l.label)).toEqual(['needs you', 'working', 'queued', 'in review', 'backlog', 'done'])
    for (const l of LANES) expect(rust).toContain(`("${l.label}", theme::`)
    const want: Record<Status, number> = { needs_you: 0, blocked: 0, working: 1, queued: 2, in_review: 3, backlog: 4, done: 5 }
    for (const [s, i] of Object.entries(want)) expect(laneOf(s as Status)).toBe(i)
  })
  it('the needs you lane lists the asking cards, then the blocked ones', () => {
    const t = (id: string) => ({ id }) as Ticket
    const g = { needs_you: [t('a')], blocked: [t('b')], working: [], queued: [t('q')], in_review: [], backlog: [], done: [] }
    expect(laneCards(g).map((l) => l.map((x) => x.id))).toEqual([['a', 'b'], [], ['q'], [], [], []])
  })
})
