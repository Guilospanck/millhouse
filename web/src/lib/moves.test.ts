import { describe, expect, it } from 'vitest'
import { dropTarget, moveCalls, queueCheck, stepTarget, unqueueCheck } from './moves'
import type { Status, Ticket } from './types'

/** The terminal app's lanes (Rust `lane_of`). */
const T: Record<Status, number> = {
  needs_you: 0,
  blocked: 0,
  working: 1,
  queued: 2,
  in_review: 3,
  backlog: 4,
  done: 5,
}

const ticket = (status: Status, pr_url?: string) => ({ status, pr_url }) as Ticket

describe('moves', () => {
  it('matches the Rust table with the terminal app lanes', () => {
    expect(stepTarget('blocked', 'right', false, T)).toEqual({ ok: 'queued' })
    expect(stepTarget('blocked', 'left', false, T)).toHaveProperty('err')
    expect(stepTarget('in_review', 'right', false, T)).toEqual({ ok: 'backlog' })
    expect(stepTarget('backlog', 'left', false, T)).toEqual({ ok: 'queued' })
    expect(stepTarget('done', 'left', false, T)).toEqual({ ok: 'backlog' })
    expect(stepTarget('queued', 'right', false, T)).toEqual({ ok: 'backlog' })
    expect((stepTarget('working', 'right', false, T) as { err: string }).err).toContain('runner')
    expect(dropTarget('blocked', 'backlog', false)).toBe('backlog')
    expect(dropTarget('blocked', 'done', false)).toBeNull()
    expect(dropTarget('working', 'done', false)).toBeNull()
    expect(dropTarget('done', 'in_review', false)).toBeNull()
  })

  it('a ticket with a PR goes back to review', () => {
    expect(stepTarget('backlog', 'left', true, T)).toEqual({ ok: 'in_review' })
    expect(dropTarget('done', 'in_review', true)).toBe('in_review')
    expect(dropTarget('backlog', 'in_review', true)).toBe('in_review')
    expect(stepTarget('backlog', 'left', false, T)).toEqual({ ok: 'queued' })
    expect(dropTarget('backlog', 'in_review', false)).toBeNull()
  })

  it('steps along the lanes as the terminal app does (its `table` test)', () => {
    expect(stepTarget('blocked', 'right', false)).toEqual({ ok: 'queued' })
    expect(stepTarget('blocked', 'left', false)).toEqual({ err: 'nowhere to move it that way' })
    expect(stepTarget('in_review', 'right', false)).toEqual({ ok: 'backlog' })
    expect(stepTarget('backlog', 'left', false)).toEqual({ ok: 'queued' })
    expect(stepTarget('backlog', 'right', false)).toEqual({ ok: 'done' })
    expect(stepTarget('done', 'left', false)).toEqual({ ok: 'backlog' })
    expect(stepTarget('queued', 'right', false)).toEqual({ ok: 'backlog' })
    expect(stepTarget('done', 'left', true)).toEqual({ ok: 'backlog' })
    expect(stepTarget('needs_you', 'left', false)).toEqual({
      err: 'answer the question first; a ticket that needs you cannot be moved',
    })
  })

  it('a drop on its own column moves nothing', () => {
    expect(dropTarget('queued', 'queued', false)).toBeNull()
  })

  it('calls the routes run_move calls', () => {
    expect(moveCalls('backlog', 'queued')).toEqual([{ kind: 'queue' }])
    expect(moveCalls('queued', 'done')).toEqual([{ kind: 'unqueue' }, { kind: 'status', status: 'done' }])
    expect(moveCalls('queued', 'backlog')).toEqual([{ kind: 'unqueue' }])
    expect(moveCalls('in_review', 'done')).toEqual([{ kind: 'status', status: 'done' }])
  })

  it('queue and unqueue guards', () => {
    expect(queueCheck(ticket('queued'))).toEqual({ err: 'already queued' })
    expect(queueCheck(ticket('working'))).toEqual({ err: 'working belongs to the runner; it cannot be moved' })
    expect(queueCheck(ticket('in_review'))).toEqual({ err: 'it cannot be queued from here' })
    expect(queueCheck(ticket('backlog'))).toEqual({ ok: true })
    expect(unqueueCheck(ticket('queued'))).toEqual({ ok: true })
    expect(unqueueCheck(ticket('backlog'))).toEqual({ err: 'not queued' })
    expect(unqueueCheck(ticket('needs_you'))).toEqual({
      err: 'answer the question first; a ticket that needs you cannot be moved',
    })
  })
})
