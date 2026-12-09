import { describe, expect, it } from 'vitest'
import { filterItems, matchParts, pickerHeader, pickerKey, projectItems } from './picker'
import type { PickItem } from './picker'
import type { ProjectEntry, StatusCounts } from './types'

const items = (...labels: string[]): PickItem[] => labels.map((l) => ({ value: l, label: l }))
const labels = (xs: PickItem[]) => xs.map((x) => x.label)

describe('filterItems', () => {
  const all = items('kestrel', 'bob', 'larkspur')
  it('matches a case-insensitive substring and keeps the order', () => {
    expect(labels(filterItems(all, 'k'))).toEqual(['kestrel', 'larkspur'])
    expect(labels(filterItems(all, 'K'))).toEqual(['kestrel', 'larkspur'])
  })
  it('returns everything for a blank query', () => {
    expect(labels(filterItems(all, ''))).toEqual(['kestrel', 'bob', 'larkspur'])
    expect(labels(filterItems(all, '  '))).toEqual(['kestrel', 'bob', 'larkspur'])
  })
  it('returns nothing without a match or items', () => {
    expect(filterItems(all, 'zzz')).toEqual([])
    expect(filterItems([], 'k')).toEqual([])
  })
})

describe('matchParts', () => {
  it('splits at the first match', () => {
    expect(matchParts('larkspur', 'k')).toEqual([
      { text: 'lar', hit: false },
      { text: 'k', hit: true },
      { text: 'spur', hit: false },
    ])
  })
  it('gives one part without a query or a match', () => {
    expect(matchParts('bob', '')).toEqual([{ text: 'bob', hit: false }])
    expect(matchParts('bob', 'z')).toEqual([{ text: 'bob', hit: false }])
  })
})

describe('pickerHeader', () => {
  it('reads as a hint, then as a count', () => {
    expect(pickerHeader(3, 3, 'projects', '')).toBe('type to filter · 3 projects')
    expect(pickerHeader(2, 3, 'projects', 'k')).toBe('2 of 3 projects')
    expect(pickerHeader(0, 0, 'projects', 'x')).toBe('0 of 0 projects')
  })
})

describe('pickerKey', () => {
  const open = (active: number, rows: number) => ({ open: true, active, rows })
  const closed = { open: false, active: 0, rows: 3 }
  it('opens a closed picker on the arrows only', () => {
    expect(pickerKey('ArrowDown', closed)).toEqual({ kind: 'open' })
    expect(pickerKey('ArrowUp', closed)).toEqual({ kind: 'open' })
    expect(pickerKey('Escape', closed)).toBeNull()
    expect(pickerKey('Enter', closed)).toBeNull()
  })
  it('moves with wrap-around', () => {
    expect(pickerKey('ArrowDown', open(2, 3))).toEqual({ kind: 'move', active: 0 })
    expect(pickerKey('ArrowUp', open(0, 3))).toEqual({ kind: 'move', active: 2 })
    expect(pickerKey('ArrowDown', open(0, 3))).toEqual({ kind: 'move', active: 1 })
  })
  it('picks the active row, even the lone + new row', () => {
    expect(pickerKey('Enter', open(1, 3))).toEqual({ kind: 'pick', index: 1 })
    expect(pickerKey('Enter', open(0, 0))).toBeNull()
    expect(pickerKey('Enter', open(0, 1))).toEqual({ kind: 'pick', index: 0 })
  })
  it('closes on Escape and ignores other keys', () => {
    expect(pickerKey('Escape', open(0, 3))).toEqual({ kind: 'close' })
    expect(pickerKey('j', open(0, 3))).toBeNull()
  })
  it('does not move without rows', () => {
    expect(pickerKey('ArrowDown', open(0, 0))).toBeNull()
  })
})

describe('projectItems', () => {
  const counts = (o: Partial<StatusCounts> = {}): StatusCounts => ({
    backlog: 0, queued: 0, working: 0, needs_you: 0, in_review: 0, blocked: 0, done: 0, ...o,
  })
  const entry = (name: string, repo_url: string | null, c = counts()): ProjectEntry => ({
    name, context: 'work', repo_url, description: null, counts: c,
  })
  const list = [
    entry('kestrel', 'https://github.com/example-org/kestrel', counts({ working: 1 })),
    entry('larkspur', null),
  ]
  it('puts the recent project first and marks it', () => {
    const r = projectItems(list, 'larkspur')
    expect(r[0].value).toBe('larkspur')
    expect(r[0].recent).toBe(true)
    expect(r[1].recent).toBeUndefined()
  })
  it('keeps the order without a recent project', () => {
    expect(labels(projectItems(list, null))).toEqual(['kestrel', 'larkspur'])
  })
  it('shows the repo without the host, tile and marks', () => {
    const r = projectItems(list, null)
    expect(r[0].detail).toBe('example-org/kestrel')
    expect(r[0].tile?.letter).toBe('K')
    expect(r[0].marks).toEqual([{ glyph: '●', n: 1, tone: 'work' }])
    expect(r[1].detail).toBeUndefined()
  })
})
