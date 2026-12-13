import { describe, expect, it } from 'vitest'
import app from '../App.svelte?raw'
import { accepts, boardIsOff, chooseComputerRow, followLink, goOff, offText, selectBoard, showBoard, type Follow } from './board-follow'

const start: Follow = { computer: 'mini', project: 'api', cursor: 'api/T-1', drawer: 'api/T-1', agentSel: 'api/T-1', inSession: true, gen: 3, loaded: true, pending: null, wentOff: false }

describe('the board follows a computer', () => {
  it('going off clears the agent selection and the session, and keeps the project and cursor', () => {
    const f = goOff(start)
    expect(f.agentSel).toBeNull()
    expect(f.inSession).toBe(false)
    expect([f.computer, f.project, f.cursor]).toEqual(['mini', 'api', 'api/T-1'])
    expect(f.loaded).toBe(false)
  })

  it('a late result for an old generation is dropped', () => {
    const asked = start.gen
    expect(accepts(start.gen, asked)).toBe(true)
    expect(accepts(followLink(start, 'off').follow.gen, asked)).toBe(false)
    expect(accepts(showBoard(start, 'box', 'web', null).gen, asked)).toBe(false)
  })

  it('off, connecting again, then back: cleared once, nothing followed until it is up, then the same selection loads again', () => {
    const off = followLink(start, 'off')
    expect(off.live).toBe(false)
    expect(off.follow.gen).toBe(start.gen + 1)
    expect([off.follow.project, off.follow.cursor]).toEqual(['api', 'api/T-1'])
    // still off, and connecting again: no second clear, nothing followed, and the board says so
    const still = followLink(off.follow, 'off')
    expect(still.follow).toBe(off.follow)
    for (const state of ['connecting', 'idle'] as const) {
      const c = followLink(off.follow, state)
      expect(c.live).toBe(false)
      expect(c.follow.gen).toBe(off.follow.gen)
      expect(offText('mini', state, c.follow.wentOff)).toBe('mini is connecting…')
    }
    const back = followLink(off.follow, 'connected')
    expect(back.live).toBe(true)
    expect([back.follow.project, back.follow.cursor, back.follow.wentOff]).toEqual(['api', 'api/T-1', false])
    expect(offText('mini', 'connected', back.follow.wentOff)).toBeNull()
  })

  it('a board that never went off follows its computer while it connects', () => {
    expect(followLink(start, 'connecting')).toEqual({ follow: start, live: true })
    expect(boardIsOff('connecting', false)).toBe(false)
    expect(offText('mini', 'connecting', false)).toBeNull()
    const shown = showBoard(goOff(start), 'box', 'web', null)
    expect(shown.wentOff).toBe(false)
  })

  it('says why the board is off in the words of the terminal app', () => {
    expect(offText('mini', 'off', false)).toBe('mini is off')
    expect(offText('mini', 'not_running', false)).toBe('server not running on mini')
    expect(offText('mini', 'local', true)).toBeNull()
  })

  it('choosing the computer shown keeps its project; another one shows its first project', () => {
    expect(chooseComputerRow('mini', 'api', 'mini', 'zzz')).toEqual({ kind: 'none' })
    expect(chooseComputerRow('mini', null, 'mini', 'api')).toEqual({ kind: 'project', project: 'api' })
    expect(chooseComputerRow('mini', null, 'mini', null)).toEqual({ kind: 'none' })
    expect(chooseComputerRow('mini', 'api', 'box', 'web')).toEqual({ kind: 'board', computer: 'box', project: 'web', ticket: null })
    const f = showBoard(start, 'box', 'web', null)
    expect([f.computer, f.project, f.cursor, f.agentSel, f.inSession]).toEqual(['box', 'web', null, null, false])
  })

  it('a selection on the computer shown stays on its board', () => {
    expect(selectBoard('mini', 'mini', 'ops')).toEqual({ kind: 'project', project: 'ops' })
    expect(selectBoard('mini', 'mini', 'api', 'api/T-2')).toEqual({ kind: 'ticket', ticket: 'api/T-2' })
    expect(selectBoard('mini', 'mini', null)).toEqual({ kind: 'none' })
    expect(selectBoard('mini', 'box', 'web', 'web/T-1')).toEqual({ kind: 'board', computer: 'box', project: 'web', ticket: 'web/T-1' })
  })

  it('is what the page runs: App.svelte asks these for its decisions', () => {
    for (const f of ['followLink', 'showBoard', 'selectBoard', 'chooseComputerRow', 'boardIsOff', 'offText', 'accepts']) {
      expect(app, f).toContain(`bf.${f}(`)
    }
    expect(app).not.toContain('isOff(summaryOf(shown))')
  })
})
