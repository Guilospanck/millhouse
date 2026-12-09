import { describe, expect, it } from 'vitest'
import { columnMark, dropResult, refusalText, type CardDrag } from './drag'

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
