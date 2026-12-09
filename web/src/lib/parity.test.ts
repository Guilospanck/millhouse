import { describe, expect, it } from 'vitest'
import raw from '../../../docs/parity.json?raw'
import { BINDINGS } from './keymap'

interface Entry {
  action: string
  web: 'key' | 'other' | 'n/a' | 'later'
  keys?: string[]
}
const list = JSON.parse(raw) as { actions: Entry[]; web_only_keys: { key: string }[] }

describe('parity list', () => {
  it('every web key in the list is bound', () => {
    for (const e of list.actions.filter((a) => a.web === 'key')) {
      for (const key of e.keys ?? []) {
        expect(
          BINDINGS.some((b) => b.key === key && b.action.name === e.action),
          `${e.action} ${key}`,
        ).toBe(true)
      }
    }
  })

  it('the key map binds nothing the list does not name', () => {
    for (const b of BINDINGS) {
      const listed = list.actions.some(
        (a) => a.web === 'key' && a.action === b.action.name && a.keys?.includes(b.key),
      )
      const webOnly = b.action.name === 'Close' && list.web_only_keys.some((w) => w.key === b.key)
      expect(listed || webOnly, `${b.action.name} ${b.key}`).toBe(true)
    }
  })
})
