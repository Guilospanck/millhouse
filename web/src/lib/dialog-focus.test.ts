import { describe, expect, it } from 'vitest'
import { dialogFocus, restoringFocus } from './dialog-focus'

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
  it('says it is giving the focus back only while it does', () => {
    const seen: boolean[] = []
    const node = { focus: () => {}, querySelector: () => null }
    const a = dialogFocus(node, () => ({ focus: () => seen.push(restoringFocus()) }))
    seen.push(restoringFocus())
    a.destroy()
    seen.push(restoringFocus())
    expect(seen).toEqual([false, true, false])
  })
})
