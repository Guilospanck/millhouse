import { describe, expect, it } from 'vitest'
import { dialogFocus } from './dialog-focus'

const el = (log: string[], name: string, connected = true) => ({ focus: () => log.push(name), isConnected: connected })

describe('dialogFocus', () => {
  it('focuses the first control, and gives the focus back on close', () => {
    const log: string[] = []
    const node = { ...el(log, 'node'), querySelector: () => el(log, 'first') }
    const a = dialogFocus(node, () => el(log, 'opener'))
    a.destroy()
    expect(log).toEqual(['first', 'opener'])
  })
  it('falls back to the dialog itself, and skips an opener that is gone', () => {
    const log: string[] = []
    const node = { ...el(log, 'node'), querySelector: () => null }
    dialogFocus(node, () => el(log, 'opener', false)).destroy()
    expect(log).toEqual(['node'])
  })
})
