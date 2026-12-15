import { describe, expect, it } from 'vitest'
import { age, meterLevel, NO_READING, today, usageRows, usd, usdShort, USAGE_TITLE, usageTitle } from './usage'
import { setThisComputer } from './computer'

/** This computer's name, as the server builds it. */
const HERE = 'this - ann/Darwin'
setThisComputer(HERE)

const NOW = Date.parse('2026-12-09T12:00:00Z')
const ago = (min: number) => new Date(NOW - min * 60_000).toISOString()
const windows = [
  { name: '5h', utilization: 0.42 },
  { name: 'week', utilization: 0.9 },
]

describe('usage', () => {
  it('ages read like the terminal app', () => {
    expect(age(0)).toBe('now')
    expect(age(59)).toBe('now')
    expect(age(60)).toBe('1m ago')
    expect(age(3599)).toBe('59m ago')
    expect(age(3600)).toBe('1h ago')
    expect(age(86400)).toBe('1d ago')
    expect(age(-5)).toBe('now')
  })

  it('meter levels', () => {
    expect(meterLevel(0.79)).toBe('ok')
    expect(meterLevel(0.8)).toBe('amber')
    expect(meterLevel(0.95)).toBe('red')
  })

  it('usd', () => {
    expect(usd(1.5)).toBe('$1.50')
    expect(usdShort(5)).toBe('$5')
    expect(usdShort(2.5)).toBe('$2.50')
  })

  it('rows of a fresh reading', () => {
    expect(usageRows({ windows, read_at: ago(2) }, NOW)).toEqual([
      { name: '5h', used: 0.42, value: '42%', level: 'ok', age: '2m ago' },
      { name: 'week', used: 0.9, value: '90%', level: 'amber', age: '2m ago' },
    ])
  })

  it('a stale reading shows a dash', () => {
    const rows = usageRows({ windows, read_at: ago(31) }, NOW)!
    expect(rows[0]).toMatchObject({ value: '–', used: 0, age: '31m ago' })
  })

  it('a stale reading has no warning colour', () => {
    const rows = usageRows({ windows: [{ name: '5h', utilization: 0.97 }], read_at: ago(31) }, NOW)!
    expect(rows[0]).toMatchObject({ level: 'ok', used: 0, value: '–' })
  })

  it('a reading without read_at is expired', () => {
    const rows = usageRows({ windows }, NOW)!
    expect(rows[0]).toMatchObject({ value: '–', used: 0, age: null })
  })

  it('no reading', () => {
    expect(usageRows({}, NOW)).toBeNull()
    expect(usageRows(null, NOW)).toBeNull()
    expect(usageRows({ windows: [], read_at: ago(1) }, NOW)).toBeNull()
    expect(NO_READING).toBe('no reading yet')
    expect(USAGE_TITLE).toBe('claude usage')
  })

  it('today', () => {
    expect(today(null)).toEqual({ total: '–', spark: '' })
    const t = today({ total_usd: 7, hours: [0, 1, 2, 4, ...new Array(20).fill(0)] })
    expect(t.total).toBe('$7.00')
    expect(t.spark.startsWith('▁▃▅█')).toBe(true)
    expect([...t.spark]).toHaveLength(24)
  })
})

describe('usageTitle', () => {
  it('names another computer', () => {
    expect(usageTitle(HERE)).toBe('claude usage')
    expect(usageTitle('mini')).toBe('claude usage · mini')
  })
})
