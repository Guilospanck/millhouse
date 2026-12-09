import { describe, expect, it } from 'vitest'
import { asking, nextNeedsYou } from './needs-you'
import type { Status, Ticket } from './types'

const t = (id: string, status: Status, secs: number) =>
  ({
    id,
    status,
    created_at: `2026-01-01T00:00:${String(secs).padStart(2, '0')}Z`,
  }) as Ticket

describe('needs you', () => {
  it('cycles oldest first', () => {
    const tickets = [t('N2', 'needs_you', 20), t('N1', 'needs_you', 10), t('N3', 'needs_you', 30), t('W', 'working', 1)]
    expect(nextNeedsYou(tickets, null)).toBe('N1')
    expect(nextNeedsYou(tickets, 'N1')).toBe('N2')
    expect(nextNeedsYou(tickets, 'N3')).toBe('N1')
    expect(nextNeedsYou(tickets, 'W')).toBe('N1')
    expect(nextNeedsYou([], null)).toBeNull()
  })

  it('finds a blocked ticket', () => {
    const tickets = [t('B', 'blocked', 10), t('R', 'in_review', 5)]
    expect(nextNeedsYou(tickets, null)).toBe('B')
  })

  it('an unparsable time sorts last, ties go by id', () => {
    const bad = { ...t('A', 'needs_you', 1), created_at: 'nope' }
    const same = [t('C', 'needs_you', 5), t('B', 'needs_you', 5), bad, t('D', 'needs_you', 9)]
    expect(asking(same).map((x) => x.id)).toEqual(['B', 'C', 'D', 'A'])
    expect(asking([{ ...bad, id: 'Z' }, bad]).map((x) => x.id)).toEqual(['A', 'Z'])
  })

  it('orders by the question time when there is one', () => {
    const a = { ...t('A', 'needs_you', 10), question: { text: '?', choices: [], step: 's', asked_at: '2026-01-01T00:00:40Z' } } as Ticket
    const b = t('B', 'needs_you', 30)
    expect(asking([a, b]).map((x) => x.id)).toEqual(['B', 'A'])
  })
})
