import { describe, expect, it } from 'vitest'
import terminalSrc from './Terminal.svelte?raw'
import { Keyed } from './keyed'

describe('Keyed', () => {
  it('starts once for equal keys, however often it is updated', () => {
    const log: string[] = []
    const k = new Keyed()
    const el = {}
    const start = (id: string) => () => {
      log.push(`open ${id}`)
      return () => log.push(`close ${id}`)
    }
    // The effect re-runs on every runner status poll with the same ticket, pane and element.
    for (let i = 0; i < 4; i++) k.update([0, true, el, 'p/T-0001'], start('p/T-0001'))
    expect(log).toEqual(['open p/T-0001'])
  })

  it('restarts when a key changes, stopping the old one first', () => {
    const log: string[] = []
    const k = new Keyed()
    const start = (id: string) => () => {
      log.push(`open ${id}`)
      return () => log.push(`close ${id}`)
    }
    k.update([0, 'a'], start('a'))
    k.update([0, 'b'], start('b'))
    // "Reopen" bumps the generation: same ticket, new connection.
    k.update([1, 'b'], start('b'))
    expect(log).toEqual(['open a', 'close a', 'open b', 'close b', 'open b'])
    k.stop()
    k.stop()
    expect(log.slice(5)).toEqual(['close b'])
    // After a stop the same keys start again.
    k.update([1, 'b'], start('b'))
    expect(log.slice(6)).toEqual(['open b'])
  })

  it('a start that returns nothing is still remembered', () => {
    let starts = 0
    const k = new Keyed()
    // No element yet: nothing to open, and nothing to stop.
    k.update([0, true, undefined, 'a'], () => void starts++)
    k.update([0, true, undefined, 'a'], () => void starts++)
    expect(starts).toBe(1)
    k.stop()
  })

  it("the terminal opens its socket only through it, keyed by reopen, pane, element and ticket", () => {
    expect(terminalSrc).toContain('session.update([generation, active, el, id], () => {')
    expect(terminalSrc.match(/new WebSocket\(/g)?.length).toBe(1)
    expect(terminalSrc.match(/new Terminal\(/g)?.length).toBe(1)
    const at = terminalSrc.indexOf('session.update(')
    expect(terminalSrc.indexOf('new WebSocket(')).toBeGreaterThan(at)
    expect(terminalSrc.indexOf('new Terminal(')).toBeGreaterThan(at)
    expect(terminalSrc).toContain('onDestroy(() => session.stop())')
  })
})
