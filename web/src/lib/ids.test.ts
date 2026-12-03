import { describe, expect, it } from 'vitest'
import { followMove, parseMove, ticketPath } from './ids'

describe('ticketPath', () => {
  it('splits_project_and_number', () => {
    expect(ticketPath('bob/T-0001')).toBe('/api/tickets/bob/T-0001')
    expect(ticketPath('my.app/T-0002')).toBe('/api/tickets/my.app/T-0002')
  })
  it('needs_the_project', () => {
    expect(() => ticketPath('T-0001')).toThrow('give the project too')
  })
})

describe('parseMove', () => {
  it('reads_a_move', () => {
    expect(parseMove('{"from":"a/T-0003","to":"b/T-0001"}')).toEqual({ from: 'a/T-0003', to: 'b/T-0001' })
  })
  it('returns_null_for_other_data', () => {
    expect(parseMove('changed')).toBeNull()
    expect(parseMove('{"from":1}')).toBeNull()
  })
})

describe('followMove', () => {
  const m = { from: 'a/T-0003', to: 'b/T-0001' }
  it('follows_the_selected_ticket', () => {
    expect(followMove('a/T-0003', m)).toBe('b/T-0001')
    expect(followMove('c/T-0001', m)).toBe('c/T-0001')
    expect(followMove(null, m)).toBeNull()
  })
})
