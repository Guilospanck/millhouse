import { describe, expect, it } from 'vitest'
import { LANE_WEIGHT, cardMeta, cardState, laneWeights } from './lanes'
import type { RunnerStep, Status, Ticket } from './types'

const counts = (o: Partial<Record<Status, number>> = {}): Record<Status, number> => ({
  backlog: 0,
  queued: 0,
  working: 0,
  needs_you: 1,
  in_review: 0,
  blocked: 0,
  done: 0,
  ...o,
})

const ticket = (o: Partial<Ticket> = {}): Ticket => ({
  id: 'kestrel/T-0004',
  title: 'x',
  project: 'kestrel',
  tags: [],
  priority: 'normal',
  status: 'backlog',
  created_at: '',
  attachments: [],
  history: [],
  description: '',
  ...o,
})

const entry = (o: Partial<RunnerStep> = {}): RunnerStep => ({
  id: 'kestrel/T-0004',
  step: 'agent',
  index: 3,
  total: 8,
  attempt: 1,
  ...o,
})

describe('laneWeights', () => {
  it('uses the fixed weights while needs you has a card', () => {
    expect(laneWeights(counts())).toEqual(LANE_WEIGHT)
  })
  it('does not change when needs you gets more cards', () => {
    expect(laneWeights(counts({ needs_you: 5 }))).toEqual(laneWeights(counts({ needs_you: 1 })))
  })
  it('gives the room to working when needs you is empty', () => {
    const w = laneWeights(counts({ needs_you: 0 }))
    expect(w.needs_you).toBe(1)
    expect(w.working).toBeCloseTo(4.5)
    expect(w.backlog).toBe(1)
    expect(w.in_review).toBe(1.9)
  })
  it('ignores other lanes counts', () => {
    expect(laneWeights(counts({ backlog: 9 }))).toEqual(laneWeights(counts({ backlog: 0 })))
  })
})

describe('cardState', () => {
  it('needs_you shows the first line of the question', () => {
    const q = { text: 'Keep logs?\nmore', choices: [], step: 'agent', asked_at: '' }
    expect(cardState(ticket({ status: 'needs_you', question: q }), null)).toEqual({
      glyph: '◉',
      text: 'Keep logs?',
      tone: 'needs',
      spin: false,
    })
  })
  it('needs_you without a question says needs you', () => {
    expect(cardState(ticket({ status: 'needs_you' }), null).text).toBe('needs you')
  })
  it('working with a step spins', () => {
    const s = cardState(ticket({ status: 'working' }), entry())
    expect(s.text).toBe('agent 3/8')
    expect(s.spin).toBe(true)
  })
  it('working and waiting is faint', () => {
    const s = cardState(ticket({ status: 'working' }), entry({ waiting: 'waiting for a computer' }))
    expect(s.glyph).toBe('◌')
    expect(s.tone).toBe('faint')
    expect(s.text).toBe('waiting for a computer')
  })
  it('working without an entry', () => {
    expect(cardState(ticket({ status: 'working' }), null)).toMatchObject({ glyph: '●', text: 'working', tone: 'work' })
  })
  it('queued', () => {
    expect(cardState(ticket({ status: 'queued' }), null).text).toBe('any free computer')
    expect(cardState(ticket({ status: 'queued' }), entry({ waiting: 'busy' })).text).toBe('busy')
  })
  it('in_review shows the PR number or falls back', () => {
    const t = ticket({ status: 'in_review', pr_url: 'https://github.com/o/r/pull/42' })
    expect(cardState(t, null).text).toBe('PR #42')
    expect(cardState(ticket({ status: 'in_review', pr_url: 'javascript:x' }), null).text).toBe('in review')
  })
  it('blocked from a missing token', () => {
    const t = ticket({ status: 'blocked', blocked_kind: 'github_token' })
    expect(cardState(t, null).text.startsWith('🔑 token ')).toBe(true)
    expect(cardState(t, null).tone).toBe('fail')
  })
  it('blocked waiting for a new image', () => {
    const t = ticket({ status: 'blocked', blocked_kind: 'toolchain_image' })
    expect(cardState(t, null).text.startsWith('🧰 image ')).toBe(true)
    expect(cardState(t, null).tone).toBe('fail')
  })
  it('backlog and done', () => {
    expect(cardState(ticket(), null)).toMatchObject({ glyph: '·', text: 'backlog', tone: 'faint' })
    expect(cardState(ticket({ status: 'done' }), null)).toMatchObject({ glyph: '✓', tone: 'done' })
  })
})

describe('cardMeta', () => {
  it('id and tags', () => {
    const t = ticket({ tags: ['compliance', 'backend'], status: 'needs_you' })
    expect(cardMeta(t)).toBe('kestrel/T-0004 #compliance #backend')
  })
  it('PR unless in review', () => {
    const pr = 'https://github.com/o/r/pull/42'
    expect(cardMeta(ticket({ status: 'working', pr_url: pr })).endsWith(' PR #42')).toBe(true)
    expect(cardMeta(ticket({ status: 'in_review', pr_url: pr }))).not.toContain('PR')
  })
  it('just the id', () => {
    expect(cardMeta(ticket())).toBe('kestrel/T-0004')
  })
})
