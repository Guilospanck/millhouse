import { describe, expect, it } from 'vitest'
import { columnMark, dropResult, liveDrag, refusalText, type CardDrag } from './drag'

const d = (over: CardDrag['over'], from: CardDrag['from'] = 'blocked', hasPr = false): CardDrag => ({
  id: 'x',
  from,
  hasPr,
  over,
})

describe('drag', () => {
  it('marks columns like the terminal app', () => {
    expect(columnMark(d('backlog'), 'backlog')).toBe('ok')
    expect(columnMark(d('done'), 'done')).toBe('no')
    expect(columnMark(d('done'), 'blocked')).toBeNull()
    expect(columnMark(d('blocked'), 'blocked')).toBeNull()
    expect(columnMark(null, 'done')).toBeNull()
    expect(columnMark(d('backlog'), 'queued')).toBeNull()
  })

  it('drops only where allowed', () => {
    expect(dropResult(d('backlog'))).toBe('backlog')
    expect(dropResult(d('blocked'))).toBeNull()
    expect(dropResult(d(null))).toBeNull()
    expect(dropResult(d('in_review', 'done', true))).toBe('in_review')
    expect(dropResult(d('in_review', 'done', false))).toBeNull()
  })

  it('says why a drop is refused, in the terminal app words', () => {
    expect(refusalText(d('queued', 'working'))).toBe('working belongs to the runner; it cannot be moved')
    expect(refusalText(d('done'))).toBe('nowhere to move it that way')
  })
})

describe('liveDrag', () => {
  const tk = (id: string, status: string) => ({ id, status }) as never
  it('keeps a drag whose card is still in its column, drops it otherwise', () => {
    const drag = d(null, 'blocked')
    expect(liveDrag(drag, [tk('x', 'blocked')])).toBe(drag)
    expect(liveDrag(drag, [tk('x', 'working')])).toBeNull()
    expect(liveDrag(drag, [])).toBeNull()
    expect(liveDrag(null, [])).toBeNull()
  })
})

describe('the lanes', () => {
  it('a blocked card over the needs you lane is over its own lane: no mark, no move', () => {
    expect(columnMark(d('needs_you', 'blocked'), 'needs_you')).toBeNull()
    expect(dropResult(d('needs_you', 'blocked'))).toBeNull()
    expect(columnMark(d('needs_you', 'queued'), 'needs_you')).toBe('no')
  })
})
