import { describe, expect, it } from 'vitest'
import { BINDINGS } from './keymap'
import { statusCounts, statusHints } from './status-line'
import type { Status, Ticket } from './types'

const t = (status: Status) => ({ id: status, status, created_at: '2026-01-01T00:00:00Z' }) as Ticket

describe('statusHints', () => {
  it('lists the keys in order', () => {
    expect(statusHints(true).map((h) => h.keys)).toEqual(['n', '⌘K', 'H/L', 'Q', 'N', 'enter', '?'])
    expect(statusHints(false)[1].keys).toBe('ctrl-K')
  })
  it('zoomed, the way back comes first', () => {
    expect(statusHints(true, true).map((h) => h.keys)).toEqual(['z/esc', 'n', '⌘K', 'H/L', 'Q', 'N', 'enter', '?'])
    expect(statusHints(true, true)[0].action).toEqual({ name: 'Zoom' })
  })
  it('every clickable hint is a real binding', () => {
    for (const mac of [true, false]) {
      for (const h of [...statusHints(mac), ...statusHints(mac, true)]) {
        if (!h.action) continue
        expect(BINDINGS.some((b) => b.key === h.key && b.action.name === h.action!.name)).toBe(true)
      }
    }
  })
})

describe('statusCounts', () => {
  it('counts needs you and working', () => {
    expect(statusCounts([t('needs_you'), t('needs_you'), t('working'), t('done')])).toEqual({ needs: 2, working: 1 })
    expect(statusCounts([])).toEqual({ needs: 0, working: 0 })
  })
})
